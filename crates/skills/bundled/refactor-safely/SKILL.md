---
name: refactor-safely
description: You are changing the structure of working code, or editing one file again and again
kind: approach
title: Refactor without changing behaviour
triggers:
  - signal:edits_of_one_file
  - task:refactor
  - task:refactoring
  - task:restructure
  - task:reorganize
  - task:reorganise
  - task:clean up
  - task:cleanup
  - task:rename
  - task:extract
  - task:decouple
  - task:deduplicate
  - task:simplify
priority: 55
version: 1
---
## When it applies

You are renaming, moving, splitting or reshaping code that works, or you notice you keep editing the
same file without converging. Refactoring is safe only when behaviour is pinned down and each
step is small.

## Steps

1. **Separate refactoring from feature work.** Either finish the behaviour change first or do the
   restructuring first, never both in one step.
2. **Pin current behaviour.** Run the existing tests. If the code is not covered, add tests that
   describe what it does today, including odd cases, before changing it.
3. **Plan the steps** as a short list of moves that each leave the code compiling and the tests
   passing: rename, extract, move, inline, change a signature with an adapter, remove the adapter.
4. **Do one move, then run the checks.** Use the compiler and the language's rename tools rather
   than search and replace where you can.
5. **Keep public interfaces stable** until every caller is moved. Then remove the old path in its
   own step.
6. **If you find yourself editing the same file repeatedly,** stop and re-read the whole file. Write
   down its target shape, then make the remaining moves toward it in order instead of patching.
7. **Review the final diff** as if someone else wrote it: no stray behaviour changes, no leftover
   adapters, no dead code.

## Stop or escalate

Stop when a step changes behaviour that a test or a caller depends on, or when the refactor grows
beyond what was asked. Report the state and the remaining steps rather than leaving a half-moved
structure.

## Anti-patterns

- A large rewrite in one go, checked only at the end.
- Fixing bugs you found while refactoring without mentioning them.
- Deleting tests that got in the way.
- Leaving both old and new paths in place.

## What to report

The target shape, the steps you took, the checks run after each, any behaviour you found and kept
as is, and anything left to do.
