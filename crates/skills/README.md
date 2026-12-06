# rusty-skills

Runtime-extensible skills. A skill is a directory with a `SKILL.md` (YAML front matter naming and
describing it, then markdown instructions) plus any files it references. Dropping one into
`.harness/skills/` gives agents a new capability with no recompilation, and the `skill.load` and
`skill.read` tools let a model fetch one on demand.

## Why it exists

The compile-time plugin trait cannot be used by someone who only wants to teach the agent a
procedure. A skill is text. The model pays for its full instructions only when it needs them: the
system prompt lists names and descriptions, and the tools load the rest.

Approach guides are skills of kind `approach`: short texts on how to approach one kind of problem
(debugging a failing check, an architecture decision, splitting a long function). Eight starter
guides are embedded in the crate (`bundled/`), and any folder overrides one by name.

## How it works

1. `catalog` walks the skills folders and builds an in-memory `SkillCatalog`; `skill` and
   `frontmatter` parse each `SKILL.md` and its metadata.
2. `provider::SkillsContextProvider` adds each skill's name and description to the system prompt.
3. `tools::load` returns a skill's instructions; `tools::read` returns a file the skill references,
   with the allowed-tools list the skill declares.
4. Sources layer from lowest to highest precedence: bundled, user, workspace, explicit roots, then
   labelled layers (`SkillsConfig::from_spec` maps the wire `SkillsSpec`). Two repository layers
   defining one guide is reported; repository guides are scoped to their repository.
5. `approach` reads a guide's `kind`, `title`, `triggers` (`signal:<kind>`, `guideline:<rule>`),
   `languages`, `paths`, `priority` and `version`. `approach_index` builds a run's
   `ApproachIndex` of in-scope guides; `approach_catalog_prompt` lists them in their own section,
   capped at 1,500 tokens by priority.
6. `tools::approach_load` returns a guide by id (an unknown id is a status with the closest ids)
   with an `ApproachDelivered` hint; `tools::approach_find` ranks guides for a described situation
   by shared words (`ranking`). `fingerprint` lets a host rediscover only when files changed.

## Key types and concepts

- **Skill**: name, description, allowed tools, instructions and files; `approach` when it is a
  guide.
- **`ApproachMeta`**: a guide's title, triggers, scope, priority and version.
- **`SkillCatalog`**: the skills found, by name.
- **`SkillsContextProvider`**: puts the catalog in the prompt.

## A worked example

```text
.harness/skills/pdf-report/SKILL.md      name: pdf-report, description: ...
model calls skill.load { name: "pdf-report" }   -> the instructions
model calls skill.read { name: "pdf-report", path: "template.tex" }
```

## Public API

- `SkillCatalog`, `SkillsConfig`, `SkillsContextProvider`, `skill_tools` (the `skill.load` and `skill.read`
  executors) and `SkillError`.
- `approach_tools` (`approach.load`, `approach.find`), `approach_index`, `approach_catalog_prompt`,
  `fingerprint`, `bundled::skills`, `ApproachMeta`, `estimate_tokens`, `body_hash`.

## Errors

`SkillError` names a malformed or missing skill and the file it came from. One bad skill does not
hide the others.

## Design decisions

- **Filesystem discovery stays out of the agent core.**
- **Paths are confined to the skill's directory**, so `skill.read` cannot reach elsewhere.

## Testing

Parsing, discovery and tool tests use temporary skill folders. Run `cargo test -p rusty-skills`.

## In the workspace

- **Depends on:** `rusty-context`, `rusty-protocol`, `rusty-tool-api`, `rusty-workspace`
  (tests: `rusty-supervision`, to check guide triggers)
- **Used by:** `rusty-engine`

## Must never

- Execute a skill's files.
- Read outside a skill's directory.
- Put a skill's full instructions in every prompt.
- Copy published text into a bundled guide; guides are original distillations.
