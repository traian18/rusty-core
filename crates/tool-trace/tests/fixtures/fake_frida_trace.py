#!/usr/bin/env python3
"""A stand-in for frida-trace in the tests: prints what frida-trace prints
(handlers, the start line, call lines with a thread header, the detach
reason) and, like frida-trace, waits for Ctrl-C after the program ends.

FAKE_FRIDA=end (default) | hang (keeps tracing) | fail (cannot spawn)."""

import os
import signal
import sys
import time

signal.signal(signal.SIGINT, lambda *_: sys.exit(0))

args = sys.argv[1:]
functions, target, program_args = [], None, []
i = 0
while i < len(args):
    flag = args[i]
    if flag in ("-i", "-m", "-I", "-a", "-x"):
        if flag != "-x":
            functions.append(args[i + 1])
        i += 2
    elif flag in ("-f", "-p", "-n"):
        target = args[i + 1]
        i += 2
    elif flag == "--":
        program_args = args[i + 1:]
        break
    else:
        i += 1

mode = os.environ.get("FAKE_FRIDA", "end")
if mode == "fail":
    print(f"Failed to spawn: unable to find executable at '{target}'", file=sys.stderr, flush=True)
    sys.exit(1)

print(f"Spawning `{target}`...", flush=True)
for name in functions:
    print(f'{name}: Auto-generated handler at "/tmp/__handlers__/libsystem_kernel.dylib/{name}.js"', flush=True)
print(f"Started tracing {len(functions)} functions. Web UI available at http://localhost:52135/", flush=True)
print("Tip: Luma is the new UI", flush=True)
print("           /* TID 0x103 */", flush=True)
print(f"    10 ms  main(argv={program_args!r}, mark={os.environ.get('TRACE_MARK')!r})", flush=True)
for n in range(3):
    for name in functions:
        print(f"    {20 + n} ms  {name}() [libsystem_kernel.dylib]", flush=True)
        print(f"    {20 + n} ms     | {name}_nocancel() [libsystem_kernel.dylib]", flush=True)

if mode == "hang":
    n = 0
    while True:
        n += 1
        print(f"  {100 + n} ms  {functions[0]}() [libsystem_kernel.dylib]", flush=True)
        time.sleep(0.1)

print("Process terminated", flush=True)
while True:
    time.sleep(0.1)
