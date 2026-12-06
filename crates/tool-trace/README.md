# rusty-tool-trace

Function-call tracing with [frida-trace](https://frida.re/docs/frida-trace/) for an agent:

- `trace_start`: spawn a program (`mode: spawn`, `program`, `args`, `cwd`, `env`) or attach to a
  process (`mode: attach`, `pid` or `process`) and trace the calls named by `functions`
  (`open`, `SSL_*`, `libssl.dylib!SSL_write`), `exclude`, `modules` (every export of a library),
  `objc_methods` (`-[NSURLSession dataTaskWithRequest:*]`) or `offsets` (`module!0x1234`, for a
  stripped binary). The program runs normally; each call prints a line, indented by call depth.
  A host should make it ask the user (the IDE marks it `PermissionMode::Ask`): it runs a program
  or injects into one.
- `trace`: `status` (state, call count, new lines), `wait` (for the program to end, at most
  `wait_seconds`), `output` (new lines, with `filter` and `limit`), `stop`.

`trace_tools(workspace, live)` returns both, sharing one trace slot. frida-trace is found on
`PATH`, in `~/.local/bin`, `~/Library/Python/*/bin` and Homebrew; when it is missing, the start
is refused with how to install it (`pip install frida-tools`).

## One live target

`live` is the session's `rusty_tool_api::LiveTarget`, shared with the debugger
(`rusty_tool_debug::debug_tools_sharing`). A start is refused while the other tool holds the
target ("stop that first"); a trace claims it while it runs and `stop` releases it. The runtime
supervisor applies the same rule to subagents: one child with the `debug` or `trace` tools runs
per parent at a time.

## How frida-trace is read

frida-trace prints a handler line per traced function, `Started tracing N functions`, then one
line per call (`  1234 ms  open() [libsystem_kernel.dylib]`, `|` for nesting) and a
`/* TID 0x103 */` header when the thread changes. It does not exit when the traced program does:
it prints why it detached (`Process terminated`) and waits for Ctrl-C. So the end is read from
the output (`session.rs`), and the tool then interrupts frida-trace (SIGINT, then a kill after
3 seconds). Up to 5000 lines are kept; older ones are dropped and counted. A filtered read leaves
the lines it skipped for a later read.

A program frida-trace spawned may outlive a stopped trace; the stop answer says so.

## Tests

- Unit tests: the command line (`frida.rs`) and output parsing (`session.rs`).
- `tests/trace_tools.rs` runs the tools against `tests/fixtures/fake_frida_trace.py`, a script that
  prints frida-trace's output and, like it, waits for SIGINT after the program ends (`FAKE_FRIDA`
  = `end`, `hang` or `fail`).
- Not covered here: a real frida-trace (not installed on the development machine).
