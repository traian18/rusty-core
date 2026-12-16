---
name: binary-triage
description: The target is a compiled binary, library or app bundle, with or without its source
kind: approach
title: Triage an unfamiliar binary
triggers:
  - task:binary
  - task:executable
  - task:dylib
  - task:.so
  - task:.dll
  - task:.exe
  - task:app bundle
  - task:firmware
  - task:disassemble
  - task:decompile
  - task:reverse engineer
  - task:reverse-engineer
  - task:mach-o
priority: 65
version: 1
---
## When it applies

You must find out how a compiled program behaves: a binary, a shared library, an app bundle, a
firmware image. Source may be missing, partial or not match the build. Start wide and cheap, and
only go deep where the question points.

## Steps

1. **Identify it.** With the `binary` tool: op `info` (format, architecture, libraries, stripped,
   protections, likely language) and op `signature` on macOS (signing, hardened runtime,
   entitlements). Without it: `file`, `otool -hlL`, `codesign -dv --entitlements -`, `readelf -hld`,
   `llvm-objdump -p`. Record this as evidence. If `info` lists protections, stop here (below).
2. **Read what it exposes:** `binary` ops `imports`, `exports`, `symbols` and `strings` (with
   `filter`; `nm` and `strings -n 8` without the tool), embedded resources and plists. Imports say what it can do (network,
   crypto, files, processes); strings name URLs, paths, formats, error messages and log lines.
3. **Write hypotheses from that surface** before disassembling anything: "it talks to
   api.example.com over HTTPS", "settings are read from ~/Library/Preferences/x.plist".
4. **Observe it running,** which is cheaper than reading assembly: run it with logging flags, watch
   files and processes it touches, its network traffic, its own logs (`log stream --process`), a
   trace of the imports your hypotheses name (`trace_start` with `functions`: each call prints a
   line, the program never stops), or a debugger with breakpoints on them (`open`, `connect`,
   `SSLWrite`): `debug_start` with `function_breakpoints`, then `debug` ops `stack`,
   `disassemble` and `memory` at each stop. Trace first to learn which calls happen; break to see
   their arguments and callers.
5. **Disassemble only the function the question needs,** found from a string or import
   cross-reference (`binary` op `xrefs` with `string` or `name`), not from the entry point. Op
   `disassemble` names what each instruction reaches; op `decompile` (Ghidra) reads faster when it
   is installed. Record the address with each finding (`binary@0x...`).
6. **Check claims against a second source:** a run against the disassembly, the docs against the
   strings. Mark a claim static only, with the reason, when the binary cannot run here.

## Stop or escalate

Stop and tell the user when the binary resists analysis on purpose: anti-debugging, licence checks,
DRM, packing or obfuscation. Do not work around protections. Also stop before running a binary of
unknown origin outside a sandbox or a throwaway VM; ask first. Analyse only what the user is
entitled to analyse.

## Anti-patterns

- Disassembling from the entry point with no question in mind.
- Trusting symbol names in a stripped or obfuscated binary.
- Running an untrusted binary on the user's machine without asking.
- Reporting guesses from strings as behaviour.

## What to report

The binary's identity (format, architecture, signing, libraries), the surface that mattered
(imports, strings), each confirmed behaviour with how it was observed and at which address, and
what stayed static only.
