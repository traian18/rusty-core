---
name: debug-failing-check
description: A test, build or lint check keeps failing after a fix attempt
kind: approach
title: Debug a failing test or build
triggers:
  - signal:same_check_failed
  - signal:checks_without_progress
  - signal:repeated_bad_attempt
  - task:failing test
  - task:failing tests
  - task:test fails
  - task:tests fail
  - task:test is failing
  - task:tests are failing
  - task:test failure
  - task:build fails
  - task:build is failing
  - task:build error
  - task:compile error
  - task:compilation error
  - task:does not compile
  - task:doesn't compile
  - task:won't compile
  - task:type error
  - task:lint error
  - task:ci is red
  - task:ci fails
  - task:ci is failing
priority: 70
version: 1
---
## When it applies

A check (test, build, type check, lint) still fails after you changed code to fix it, or fails in a
way you did not predict. Another edit made on the same guess is unlikely to help. Change method.

## Steps

1. **Stop editing.** Re-run only the failing check and read the first error in full, not the
   summary line. Later errors are often caused by the first one.
2. **Reproduce it narrowly.** Run the single test or the single crate/package, so one run takes
   seconds and shows one failure.
3. **State one hypothesis in a sentence:** "X fails because Y". If you cannot write it, you do not
   understand the failure yet. Go back to step 1 and read the code the error points at.
4. **Test the hypothesis before fixing it.** Add a print, an assertion or a smaller test that would
   show Y is true. Run it. A fix built on an unconfirmed guess is how loops start.
5. **Fix the cause, in the smallest change.** Then re-run the narrow check, then the wider suite.
6. **If the hypothesis was wrong,** write down what you ruled out and form the next one. Do not
   revert to the previous guess.
7. **Remove the probes** you added once the check passes.

Check the boring causes early: a stale build, a file you edited but that is not the one the check
compiles, a test reading fixtures from another path, an environment variable, test order, a
cached snapshot.

## Stop or escalate

After two hypotheses that were tested and wrong, stop and report instead of trying a third blind
change. Also stop when the failure is in code or setup you were not asked to touch (a broken
dependency, a flaky external service, a failure that exists on the main branch).

## Anti-patterns

- Editing several things at once and re-running everything.
- Weakening the check (skipping the test, loosening the assertion, adding `#[ignore]`) to make it
  pass.
- Reading the error summary but not the error.
- Repeating a fix that already failed with a small variation.

## What to report

The failing check and its first error, the hypotheses you tested and what each showed, the cause
you found, the change that fixed it, and the checks you ran afterwards. If you stopped, say which
hypotheses are ruled out and what you would look at next.
