---
name: investigate-runtime-bug
description: The program does the wrong thing at run time and the cause is not yet known
kind: approach
title: Investigate a runtime bug
triggers:
  - task:bug
  - task:crash
  - task:crashes
  - task:crashing
  - task:doesn't work
  - task:does not work
  - task:not working
  - task:stopped working
  - task:exception
  - task:stack trace
  - task:stacktrace
  - task:hangs
  - task:freezes
  - task:wrong result
  - task:wrong value
  - task:unexpected behaviour
  - task:unexpected behavior
  - task:null pointer
  - task:nullpointerexception
priority: 60
version: 1
---
## When it applies

A user or a test reports wrong behaviour (a wrong value, a crash, a hang, missing output) and it is
not obvious which code is responsible. The goal is to find the cause before changing anything.

## Steps

1. **Pin down the symptom.** Write what was expected, what happened, and the exact input or steps.
   If you cannot reproduce it, say so and collect what is known (logs, versions, data) first.
2. **Reproduce it with the smallest input you can,** ideally as a failing test. A failing test
   proves the bug exists and later proves it is gone.
3. **Find where good becomes bad.** Trace the data from input to output. Pick a point halfway, check
   whether the value is still correct there, and keep halving. Use logs, a debugger or assertions,
   not reading alone.
4. **Read the code at that point carefully,** including what calls it and what it assumes (nulls,
   ordering, units, time zones, concurrency, caching, error paths that return a default).
5. **Explain the cause in one or two sentences** and check that it explains every symptom, not just
   the one you started with.
6. **Fix the cause where it starts,** not where it shows. Keep the reproducing test. Look for the
   same mistake in sibling code.
7. **Run the related tests** and remove any temporary logging.

## Stop or escalate

Stop and report when the bug depends on something you cannot observe (production data, another
service, hardware), or when the fix would change a public behaviour others rely on. Report what you
narrowed it down to.

## Anti-patterns

- Fixing the place where the symptom appears with a special case.
- Catching and hiding an error so the crash goes away.
- Changing several suspects at once.
- Declaring it fixed without a test that failed before and passes now.

## What to report

The symptom and reproduction, where the data first went wrong, the cause, the fix, the test that
now covers it, and any similar code you checked or changed.
