---
name: test-existing-code
description: You need to add tests for code that already exists or has few tests
kind: approach
title: Write tests for existing code
triggers:
  - task:add tests
  - task:add a test
  - task:add unit tests
  - task:write tests
  - task:write a test
  - task:unit test
  - task:unit tests
  - task:integration test
  - task:integration tests
  - task:test coverage
  - task:tests for
  - task:missing tests
priority: 50
version: 1
---
## When it applies

You are asked to add tests, or you need tests before changing code that has little coverage. The
goal is tests that would catch a real regression, not tests that only raise a coverage number.

## Steps

1. **Learn how the project tests.** Find the test folders, helpers, fixtures and the command that
   runs a single test. Follow the same style and naming.
2. **List the behaviours, not the functions.** For each public entry point, write the cases that
   matter: the normal path, boundaries (empty, one, many, maximum), invalid input, and each error
   it can return.
3. **Start with the case most likely to break** or most important to users, then widen.
4. **Arrange, act, assert.** Build the smallest input, call the public interface, and assert on the
   observable result. Assert the specific value, not just "no error".
5. **Keep tests independent.** No shared mutable state, no reliance on test order, no real network
   or clock unless the project already does that; use the project's fakes or temporary folders.
6. **Check each new test can fail.** Break the code briefly or invert an assertion and confirm the
   test goes red, then restore it.
7. **Name tests as sentences** describing the behaviour (`rejects_an_expired_token`).
8. **If the code is hard to test,** note why (hidden I/O, globals, long functions) rather than
   reaching into private internals. Suggest the smallest seam that would help.

## Stop or escalate

If a test reveals a bug, do not silently change the expected value to match. Report the bug and
ask whether to fix it now. Stop if testing needs a refactor larger than the task.

## Anti-patterns

- Tests that repeat the implementation line by line.
- Snapshot tests of large outputs nobody will read.
- Mocking the thing under test.
- Asserting only that a function was called.

## What to report

The behaviours covered, the tests added and where, the command to run them, any test you checked
could fail, bugs found, and gaps you left with the reason.
