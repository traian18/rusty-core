"""A scripted debug adapter for the session tests: answers the requests a
native debugger gets (function and instruction breakpoints, disassembly,
memory) the way the Debug Adapter Protocol specifies, with fixed data."""

import base64
import json
import sys

seq = 0
launch_seq = None
functions = []


def send(message):
    global seq
    seq += 1
    message["seq"] = seq
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def respond(request, body=None, success=True, message=None):
    reply = {"type": "response", "request_seq": request["seq"], "command": request["command"], "success": success}
    if body is not None:
        reply["body"] = body
    if message:
        reply["message"] = message
    send(reply)


def event(name, body=None):
    send({"type": "event", "event": name, "body": body or {}})


def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            if length is not None:
                break
            continue
        name, _, value = line.decode().partition(":")
        if name.lower() == "content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))


while True:
    request = read()
    if request is None:
        break
    if request.get("type") == "response":
        continue
    command = request["command"]
    args = request.get("arguments", {})
    if command == "initialize":
        respond(request, {
            "supportsConfigurationDoneRequest": True, "supportsFunctionBreakpoints": True,
            "supportsInstructionBreakpoints": True, "supportsDisassembleRequest": True,
            "supportsReadMemoryRequest": True, "supportsLogPoints": True,
        })
    elif command == "launch":
        launch_seq = request
        # A reverse request the client must refuse.
        send({"type": "request", "command": "runInTerminal", "arguments": {"args": ["x"]}})
        event("initialized")
    elif command == "setFunctionBreakpoints":
        functions = [b["name"] for b in args["breakpoints"]]
        respond(request, {"breakpoints": [{"verified": True} for _ in functions]})
    elif command == "setInstructionBreakpoints":
        refs = [b["instructionReference"] for b in args["breakpoints"]]
        respond(request, {"breakpoints": [{"verified": r.startswith("0x")} for r in refs]})
    elif command == "setBreakpoints":
        respond(request, {"breakpoints": [{"verified": True, "line": b["line"]} for b in args["breakpoints"]]})
    elif command == "configurationDone":
        respond(request)
        respond(launch_seq)
        if functions:
            event("stopped", {"reason": "function breakpoint", "threadId": 1})
    elif command == "threads":
        respond(request, {"threads": [{"id": 1, "name": "main"}]})
    elif command == "stackTrace":
        respond(request, {"stackFrames": [
            {"id": 100, "name": "add", "line": 0, "column": 0, "instructionPointerReference": "0x1000", "moduleId": "prog"},
            {"id": 101, "name": "main", "source": {"path": "/w/prog.c"}, "line": 9, "column": 1},
        ]})
    elif command == "scopes":
        respond(request, {"scopes": [
            {"name": "Locals", "variablesReference": 5, "expensive": False},
            {"name": "Registers", "variablesReference": 6, "expensive": False},
        ]})
    elif command == "variables":
        respond(request, {"variables": [{"name": "a", "value": "1", "type": "int", "variablesReference": 0}]})
    elif command == "evaluate":
        ok = args.get("frameId") in (100, 101)
        respond(request, {"result": "42", "variablesReference": 0}, success=ok, message=None if ok else "bad frame")
    elif command == "disassemble":
        base = int(args["memoryReference"], 16)
        count = args["instructionCount"]
        respond(request, {"instructions": [
            {"address": hex(base + 4 * (args.get("instructionOffset", 0) + i)), "instruction": "nop", "symbol": "add"}
            for i in range(count)
        ]})
    elif command == "readMemory":
        data = b"hello-rusty\x00\x01\x02\x03\x04"[: args["count"]]
        respond(request, {"address": args["memoryReference"], "data": base64.b64encode(data).decode()})
    elif command in ("continue", "next"):
        respond(request, {"allThreadsContinued": True})
        event("output", {"category": "stdout", "output": "hello-rusty 6\n"})
        event("exited", {"exitCode": 0})
        event("terminated")
    elif command == "disconnect":
        respond(request)
        break
    else:
        respond(request, success=False, message="unsupported: " + command)
