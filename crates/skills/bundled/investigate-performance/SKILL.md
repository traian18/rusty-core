---
name: investigate-performance
description: Something is too slow or uses too much memory and you need to find out why
kind: approach
title: Investigate a performance problem
triggers:
  - task:slow
  - task:slower
  - task:too slow
  - task:performance
  - task:faster
  - task:speed up
  - task:latency
  - task:memory leak
  - task:memory usage
  - task:high cpu
  - task:cpu usage
  - task:takes too long
  - task:times out
  - task:optimize
  - task:optimise
  - task:bottleneck
  - task:n+1
priority: 55
version: 1
---
## When it applies

A request, build, page or job is slower than it should be, or memory grows. Guessing at the cause
and optimising it is the usual mistake. Measure first.

## Steps

1. **Define the target.** Write the operation, the input size, the current time or memory, and what
   would be good enough. Without a number you cannot tell when to stop.
2. **Make a repeatable measurement.** Use a benchmark, a timed script or the project's own
   profiling setup, on realistic input. Run it a few times and note the spread.
3. **Profile before changing code.** Use a profiler, tracing spans or timing logs around the main
   stages to see where the time actually goes.
4. **Look for the usual large causes first:** work repeated in a loop (queries, file reads, regex
   compiles), an algorithm that grows with the square of the input, missing indexes or caches,
   blocking calls on a hot path, large copies, chatty I/O.
5. **Change one thing,** the biggest measured cost, and measure again with the same setup.
6. **Keep the change only if it helps** by a meaningful amount and keeps behaviour and readability.
   Revert changes that do not move the number.
7. **Add a guard** where the project supports it (a benchmark, a test with a size limit) so the
   problem does not come back unnoticed.

## Stop or escalate

Stop when the target is met. Escalate when the fix needs a design change (new storage, caching
with invalidation, a different algorithm across modules) or trades correctness for speed. Present
the measurements and options.

## Anti-patterns

- Optimising code that the profile shows is not hot.
- Measuring once, on a tiny input.
- Adding a cache without saying when it is cleared.
- Many small micro-optimisations instead of fixing the main cost.

## What to report

The target, the measurement setup, the profile's main costs, the change made, before and after
numbers, and any remaining cost with a suggested next step.
