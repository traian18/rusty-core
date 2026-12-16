---
name: read-unfamiliar-code
description: You are reading a lot of unfamiliar code without getting closer to a change
kind: approach
title: Read unfamiliar code with a purpose
triggers:
  - signal:tokens_since_edit
  - signal:reads_of_one_file
  - task:how does
  - task:walk me through
  - task:what does
  - task:where is
  - task:overview of
  - task:unfamiliar
  - task:new to this codebase
  - task:explain how
  - task:explain what
  - task:explain why
priority: 50
version: 1
---
## When it applies

You need to change or explain code you do not know, and you have been reading files for a while
without a clear picture, or you keep re-reading the same file. Reading everything is slow and
does not converge. Read toward a question.

## Steps

1. **Write the question** you need answered, in one sentence: "Where is the request validated?",
   "What calls this function and with what?".
2. **Start from the map, not the files.** Use the project overview, module docs, folder structure
   and any repository overview or symbol tools to find the two or three places that matter.
3. **Search for names, then follow references.** Search for the error message, the route, the
   setting name or the type the user mentioned. From there, follow calls one level at a time.
4. **Read signatures before bodies.** Types, public functions and their docs tell you most of what
   a module does. Open a body only when the answer is inside it.
5. **Keep notes as you go:** the path through the code, file and line, in a few lines. Do not
   re-read a file you already summarised; read your note.
6. **Confirm by running something** when possible: a test that exercises the path, a log line, a
   small script.
7. **Stop reading when you can answer the question** and name the place to change. Make the change,
   then read further only if the change shows you need to.

## Stop or escalate

If after two searches you still cannot locate the area, ask the user for a pointer (a file, a
feature name, a reproduction) rather than reading on.

## Anti-patterns

- Opening every file in a folder.
- Reading the same large file several times in full.
- Reading generated, vendored or test-fixture code to understand behaviour.
- Planning a change before finding the code it touches.

## What to report

The question, the path you found (files and functions), how you confirmed it, and where the
change belongs.
