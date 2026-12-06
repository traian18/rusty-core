# rusty-tool-debug

A Debug Adapter Protocol (DAP) client and the two tools an agent drives it with:

- `debug_start`: run a program (or attach to a process) under a debug adapter, with logpoints and
  breakpoints set before it starts. A host should make it ask the user (the IDE marks it
  `PermissionMode::Ask`): it runs a program.
- `debug`: work the live session: `status`, `logpoint`, `breakpoint`, `function_breakpoint`,
  `instruction_breakpoint`, `clear`, `continue`, `step`, `pause`, `wait`, `stack`, `variables`,
  `evaluate`, `disassemble`, `memory`, `output`, `stop`.

`debug_tools(workspace)` returns both, sharing one session slot: one debug session at a time.
`debug_start` refuses while a session is live ("stop it first") and replaces one that has ended.

## Adapters

| `adapter` | For | Found as |
|-----------|-----|----------|
| `lldb` | native code and binaries without source | `lldb-dap` (or `lldb-vscode`) on `PATH`, Homebrew LLVM, then `xcrun -f lldb-dap` |
| `debugpy` | Python scripts and modules | a project `.venv`/`venv`/`env` Python that imports debugpy, then `python3`/`python` |
| `delve` | Go | `dlv dap` on `PATH`, reached over the local TCP port it prints |

Left out, the adapter follows the program: `.py` or a module goes to debugpy, `.go` to delve,
anything else to lldb. A missing adapter is reported with how to install it.

## How a call answers

Every answer is the run state (`running`, `stopped` with reason and thread, `exited` with its
code, `terminated`), the top frames when stopped, the points with where the adapter placed them
(an unverified point says why), and the program's output since the last call, capped at 200
lines. Logpoint lines are their own category, shown `[logpoint] ...`, so they never split a line
the program is printing. Calls that run (`debug_start`, `continue`, `step`, `wait`) wait at most
`wait_seconds` (cap 300) for a stop or the end; after the end they wait briefly for the
adapter's `terminated` so trailing output is kept.

## Layout

- `dap/`: the framing (`codec.rs`) and the request/response/event client (`client.rs`).
- `adapter.rs`: locating and starting adapters, their `launch`/`attach` arguments.
- `session/`: the handshake (`mod.rs`), run state and output (`state.rs`), breakpoint sets
  (`breakpoints.rs`), stack, variables, evaluate, disassembly and memory (`inspect.rs`).
- `tool/`: the two tools, their input, the ops and the report.

## Tests

- `tests/session_protocol.rs`: the session against a scripted adapter
  (`tests/fixtures/fake_adapter.py`): function and instruction breakpoints, disassembly, memory.
- `tests/real_adapters.rs`: the tools against debugpy and lldb-dap. Each test returns early,
  saying so, when its adapter is not installed, and the lldb test does when lldb crashes while
  loading the program (an lldb older than the OS does on every binary).
