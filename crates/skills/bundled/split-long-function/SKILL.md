---
name: split-long-function
description: A function or file is over a size or complexity limit, or you cannot make it smaller
kind: approach
title: Split a long or complex function
triggers:
  - guideline:limits
  - task:long function
  - task:too long
  - task:too complex
  - task:complexity
  - task:break up
  - task:split the function
  - task:split this function
  - task:split the file
  - task:split this file
  - task:god class
  - task:large file
priority: 65
version: 1
---
## When it applies

A guideline limit on length, nesting or complexity is broken, or a function is hard to follow and
earlier attempts to shorten it only moved lines around. The aim is smaller pieces with clear names,
with no change in behaviour.

## Steps

1. **Make sure it is covered.** Find or add tests that exercise the function's main paths. Run them
   before you start, so you know they pass.
2. **Read it and mark the stages.** Most long functions do a sequence: validate input, gather data,
   decide, act, format the result. Write the stages down as comments if that helps.
3. **Extract one stage at a time** into a function named after what it returns or decides, not
   after where it came from (`pending_orders`, not `part2`). Pass in what it needs and return what
   the next stage uses. Avoid passing large mutable state around.
4. **Flatten nesting** with early returns for error and edge cases, so the main path reads top to
   bottom.
5. **Replace long conditionals** with a lookup, a match over a small enum, or one function per
   case, when the branches do the same kind of thing.
6. **Run the tests after each extraction.** Keep each step small enough to undo.
7. **If the file is the problem,** move a group of related functions into their own module behind
   one public function, following the project's module conventions.

## Stop or escalate

If a piece cannot be extracted without changing behaviour, or the function is long because the
problem is (a large match over a protocol, generated tables), say so and ask whether an exception
to the limit is acceptable instead of forcing a split.

## Anti-patterns

- Splitting by line count into `step1`, `step2`, `helper`.
- Extracting functions that take eight parameters or a giant context struct.
- Changing behaviour "while you are there".
- Silencing the limit with an allow attribute without saying so.

## What to report

What the function did, the pieces you extracted and their names, the tests you ran before and
after, and whether the limit is now met. Name any remaining exception and why.
