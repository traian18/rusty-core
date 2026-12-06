# rusty-tool-binary

The `binary` tool: static analysis of an executable for an agent. It reads the file and never
runs it, so a host can allow it in any mode and hand it to subagents.

It reads Mach-O (universal binaries, and `.app`, `.framework`, `.appex`, `.xpc` and `.bundle`
bundles resolved to their main executable), ELF (executables, shared libraries, objects) and PE.
Any other file is refused, so the tool cannot be used to read arbitrary text. Larger than 1 GiB is
refused too. The last binary read stays parsed for the next call, and a call may leave `path` out to
use it again.

## Ops

| op | Answers |
|----|---------|
| `info` | format, architecture (and a universal binary's slices), kind, entry, libraries, counts, facts (PIE, NX, stripped, signed, encrypted, .NET), hints (likely languages, protections, notes) |
| `sections` | sections with address, size, code, writable |
| `symbols`, `imports`, `exports` | names and addresses; `filter`, `offset`/`limit` paging |
| `strings` | printable text with its address and section; `filter`, `pattern` (regex), `section`, `min_length`, `wide` (UTF-16, default on for PE) |
| `disassemble` | a function (`name`) or from an `address`, annotated (below) |
| `xrefs` | the instructions reaching a `string`, an import or function `name`, or an `address` |
| `decompile` | C-like pseudocode from Ghidra headless |
| `signature` | macOS `codesign`: signer, team, hardened runtime, entitlements, what they allow |

Addresses are printed `0x...`; an investigation cites them as `binary@0x...`.

## How it works

- **Parsing** (`parse/`, goblin) builds one format-neutral `Image`. Mach-O imports come from the
  symbol table's undefined externals (present with dyld info and chained fixups). The indirect symbol
  table names each import's stub and pointer slots; goblin leaves out the section headers'
  `reserved1`/`reserved2`, so those are read in `parse/macho.rs`. `LC_FUNCTION_STARTS` gives a
  stripped binary its functions (`sub_<address>`). arm64 `__objc_stubs` entries are named
  `objc_msgSend$<selector>` by decoding their selector load.
- **Disassembly** (`disasm/`) runs `llvm-objdump` (or GNU objdump for ELF/PE) over an address range.
  It drops objdump's `<symbol+offset>` guesses (on Mach-O it names every stub after the last
  symbol it saw) and adds its own names. It names branch targets and imports, the strings an arm64
  `adrp`/`add` pair or an x86 RIP-relative operand reaches, and pointer slots, CFStrings and
  selector references. A call clears the caller-saved registers it was tracking.
- **Cross-references** disassemble all the code once per question and keep the instructions that
  reach a target. A string target also counts the pointers to it (a selector reference, a CFString).
  A hit inside a stub is followed once to the stub's callers. An import's own stub reading its slot
  is not counted. More than 256 MiB of code is refused.
- **Objects** (`.o`) are not linked, so their targets name nothing. A disassembly shows each
  instruction's relocation instead (`; reloc printf-0x4`), and `xrefs` is refused.
- **Decompiling** (`decompile/`) runs `analyzeHeadless` from `PATH`, `GHIDRA_INSTALL_DIR`, a
  Homebrew cask or `/Applications`. The first call on a binary imports and analyses it into a
  project under the temp folder (up to 15 minutes). Later calls reuse it read-only. The function is
  named to Ghidra by file offset (`RustyDecompile.java`), which stays the same when Ghidra rebases
  an image. One Ghidra runs at a time.

## Tests

- Unit tests: string scanning, objdump line parsing, codesign parsing, Ghidra arguments and
  results.
- `tests/binary_tool.rs` compiles fixtures with `cc` and runs the tool on them: thin, universal
  and stripped Mach-O, and an ELF object. It also reads `/bin/ls`. Each test returns early, saying
  so, when it cannot build its fixture.
- Not covered here: PE files (no fixture can be linked on macOS without lld or mingw) and
  decompiling (Ghidra is not installed on the development machine; only its arguments and result
  parsing are tested).
