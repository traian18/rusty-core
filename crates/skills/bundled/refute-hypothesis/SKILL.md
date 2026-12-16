---
name: refute-hypothesis
description: You are about to confirm a claim about how something works, and nobody has tried to break it
kind: approach
title: Try to break a hypothesis before confirming it
triggers:
  - task:root cause
  - task:prove that
  - task:hypothesis
priority: 55
version: 1
---
## When it applies

You have evidence for a hypothesis and are about to confirm it, conclude an investigation, or build
a fix on it. Supporting evidence is easy to find once you believe something; one contrary
observation outweighs many agreeing ones.

## Steps

1. **Write what would be different if the hypothesis were false.** "If the middleware set the
   cookie, the stack at Set-Cookie would include it"; "if the cache served it, a cold start would
   be slower". If nothing would differ, the hypothesis says nothing yet: sharpen it.
2. **List the rivals:** two other explanations that fit the same evidence. Each needs its own
   prediction that separates it from yours.
3. **Run the check most likely to fail it,** not the one most likely to pass: an input at the
   edge, the other platform, the path with the feature turned off, a fresh process with no cache.
4. **Ask a second pair of eyes.** Spawn a verifier subagent with the hypothesis, the evidence ids
   and the instruction to find a contradiction; it reports what it tried and records any refuting
   evidence in the case file.
5. **Decide on the evidence, not the effort spent:** confirm when the checks that could have failed
   did not; refute when one failed; narrow the claim when it holds only in some cases, and record
   the cases.
6. **Keep the refuted ones.** A refuted hypothesis with its evidence tells the next person where
   not to look.

## Stop or escalate

Stop and report the hypothesis as unconfirmed when no check you can run here could separate it from
its rivals (it needs production data, hardware, another team's service). Say which check would.

## Anti-patterns

- Counting more agreeing evidence as stronger confirmation.
- Testing only the input the hypothesis was built from.
- Quietly widening a claim after a check fails so it still fits.
- Deleting or not recording a failed check.

## What to report

For each hypothesis: the prediction that could have failed it, the check run, the result, and the
rivals ruled out. For a narrowed claim, the cases it holds in.
