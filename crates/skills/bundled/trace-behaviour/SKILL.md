---
name: trace-behaviour
description: You need to know what an application actually does at run time, not what its code suggests
kind: approach
title: Trace a behaviour end to end
triggers:
  - signal:reads_of_one_file
  - task:what happens when
  - task:trace
  - task:which component
  - task:who calls
  - task:what calls
  - task:data flow
  - task:at run time
  - task:at runtime
priority: 65
version: 1
---
## When it applies

The question is about behaviour: what happens when a user clicks X, which component writes a file,
what a service sends, why a value changes. Reading code gives candidates; only a run shows which
one is true. Rereading the same files is the sign you have reached the limit of reading.

## Steps

1. **Name the behaviour as an observable event:** "after POST /login the response carries
   Set-Cookie", not "how auth works". Write what you expect to see and where you would see it.
2. **Find the cheapest place to observe it.** In order: existing logs and debug flags
   (`RUST_LOG`, `DEBUG=*`, `--verbose`), a test that drives the path, a logpoint or breakpoint in a
   debugger, a temporary log line, a network or file capture. Prefer what changes no code. When the
   session has `debug_start`, logpoints (`file`, `line`, `message` with `{expressions}`) print each
   pass without stopping or editing the code. When it has `trace_start`, frida-trace prints each
   call to the functions you name (`open`, `connect`, `SSL_write`), with source or without.
3. **Mark the path at both ends and one point between.** Entry (the request, the event handler),
   exit (the response, the write) and a suspected middle. Run once. The middle tells you which half
   to look in next, as in a binary search.
4. **Run the smallest thing that shows it:** one request, one test, one command, with the inputs
   written down so the run can be repeated exactly.
5. **Record every run as evidence** with the command that produced it and the relevant output
   lines, linked to the hypothesis it bears on. Save long output as the evidence detail, not in your
   reply.
6. **Follow the data, not the call graph.** When a value is wrong or a step is missing, ask where
   that value was last right, and move the observation point there.
7. **Remove what you added:** temporary log lines, flags you turned on, files you created.

## Stop or escalate

Stop and ask the user when observing needs credentials, production data, a device or a service you
cannot reach, or a command that changes shared state (sends mail, writes a real database, charges
money). Say what you would run and what it would show.

## Anti-patterns

- Concluding from reading alone that a path is taken.
- Adding many log lines at once and reading them all; place few, move them.
- Running the whole app when one test or one request shows the same thing.
- Leaving instrumentation behind.

## What to report

The behaviour as a sequence of observed steps, each with its evidence (command and output, or
location), the point where expectation and observation differed, and anything you could not observe.
