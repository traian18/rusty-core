---
name: architecture-decision
description: You must decide where new code lives, how modules are split, or how parts depend on each other
kind: approach
title: Make an architecture or module-boundary decision
triggers:
  - task:architecture
  - task:architectural
  - task:new module
  - task:new service
  - task:new package
  - task:new crate
  - task:new component
  - task:module boundary
  - task:module boundaries
  - task:where should
  - task:where to put
  - task:how to structure
  - task:layering
  - task:dependency direction
  - task:microservice
priority: 60
version: 1
---
## When it applies

Before writing code that adds a module, a service, a public type or a dependency between parts, or
when a change does not fit the current structure. A wrong boundary is cheap to fix now and
expensive later.

## Steps

1. **Read the existing shape first.** Find where similar features live, the project's stated
   conventions and any layering rules or dependency checks. Follow them unless you have a reason
   you can state.
2. **Name the responsibility** of the new code in one sentence without "and". If you need "and",
   it is probably two parts.
3. **List what it needs and who needs it.** Dependencies should point from the specific to the
   general and from I/O to pure logic, never back. Check that no cycle appears.
4. **Write down two or three options,** including the simplest one (put it next to the code that
   uses it). For each, note what changes if requirements grow, how it is tested, and how much
   existing code moves.
5. **Choose the simplest option that keeps the dependency direction right** and can be tested
   without the whole system. Prefer one public entry point per module, with internals kept private.
6. **Define the interface before the body:** the types that cross the boundary and the errors they
   can return.
7. **Record the decision** where the next person will look (module docs, a design note), with the
   option you rejected and why.

## Stop or escalate

Ask before a decision that changes a public API, a stored data format, a dependency between
packages, or a layering rule. Present the options and your recommendation. Do not quietly pick one.

## Anti-patterns

- A "utils" or "common" module that collects unrelated code.
- A new abstraction with a single implementation and no second use in sight.
- Copying a pattern from another project that does not match this one's conventions.
- Deciding by file size alone instead of by responsibility.

## What to report

The decision, the options considered, why the chosen one fits the existing structure, the
interface it exposes, and anything you need the user to confirm.
