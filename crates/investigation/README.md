# rusty-investigation

The case file behind reverse-engineering and debugging in one agent session: the `investigation`
tool.

An investigation keeps the question, the hypotheses (`H1`, `H2`, ...), the evidence behind each
(`E1`, ...) and the behaviour model written from them, in `<root>/<id>/`:

- `case.json`: the state.
- `case.md`: the same, for people. Runtime evidence is marked `*`.
- `evidence/E<n>.txt`: long outputs saved from `detail`.

The root (the IDE uses `<workspace>/.rusty/investigations`) gets a `.gitignore` of `*`.

## Rules

- A hypothesis is **confirmed** only with linked supporting evidence. A `behaviour` claim also
  needs runtime evidence (`command`, `trace`, `debugger`, `capture`, `observation`), or
  `static_only` with the reason in `note`.
- **Refuted** needs linked refuting evidence; **dropped** needs a note.
- An investigation is **concluded** only with evidence recorded and no hypothesis left open.
  Concluding without a behaviour model, or without a visit to the `refute` phase, gives a warning.
- `gate` fails while the session's investigation is open. A profile's completion gate calls it
  (the IDE's single-agent profile does), so a run ends with the case concluded or paused.

## Ops

`start`, `open`, `list`, `status`, `phase`, `hypothesis`, `evidence`, `model`, `conclude`,
`pause`, `gate`: one flat argument object, `op` says which fields matter (see `input.rs`).

## Sessions and subagents

One `InvestigationTool` per session. It remembers the active case, so subagents spawned with the
tool write to the same case. Every op holds one lock, so concurrent subagents never lose a write.
A new session finds earlier cases with `list` and resumes one with `open`.

## Layout

| Module | Responsibility |
|---|---|
| `model.rs` | The case file types |
| `rules.rs` | What a transition, a conclusion and the gate require |
| `ops.rs` | Each op applied to a case, and the suggested next step |
| `store.rs` | Files on disk, ids, the listing |
| `render.rs` | `case.md` and the compact board |
| `input.rs` | The tool's arguments |
| `tool.rs` | The `ToolExecutor` |
