# Core redesign

Status: draft for review, 2026-12-25. Nothing here is built yet. For the code as it is today, read
[ARCHITECTURE.md](ARCHITECTURE.md).

## Why

The core works, but its structure does not explain it:

- It has 55 crates, and following one message means reading at least five of them.
- The loop is written as "apply a command, dispatch effects", so its steps are not visible.
- The text the model receives is assembled in at least eight places in the core and in the IDE's
  TypeScript.
- Tools and model calls exist twice, once in the core and once in the IDE.
- The reasons behind the design are in documents, not next to the code.

A person who opens the code should see how a request becomes work, what the system remembers, and why
it was built that way, including where it is weak.

## Summary

```text
IDE / other app
   │ request                    Host: approvals, questions, progress, credentials
   ▼
RECIPE ──► PLANNER ──► ExecutionPlanned ──► EXECUTOR
   ▲          │           (saved)            1 prepare turn  ◄──► CONTEXT
   │          └──► ExecutionRejected         2 ask model     ───► MODELS
CONTEXT parts      (with reasons)            3 run tools     ───► TOOLS
                                             4 check finish
                                             5 finish
```

- The **recipe** says what is wanted.
- The **planner** decides what may happen.
- The **executor** does it and applies the planner's rules to what actually happens.
- **Context** decides what the model sees.

Code sketches show the intended shape. Names and signatures may change once they compile.

## How decided each part is

| Topic | Status |
|---|---|
| Strict steps; recipe → planner → event → executor | Agreed |
| Planner does not judge individual tool calls | Agreed |
| Some checks run during the run | Agreed |
| Context is a separate crate; the run halts to compact | Agreed |
| Personal prompt edits first | Agreed |
| Core owns tools; malformed file and command calls are always refused | Agreed |
| Core owns model calls | Agreed |
| "Ask first" rules stay; `conversation_id` per chat and `run_id` per message | Agreed |
| Pause lets the current step finish, then holds | Agreed |
| Behaviours are a context section the model can change by calling a tool | Agreed |
| Everything else in this document | Proposed |

## Technical context

What the code does today, and why it matters here:

- **Loop:** `runtime/src/agent_runner.rs` receives commands, `agent-core` turns each into effects, and
  `agent_runner/dispatch.rs` carries them out. Tools can start while the model is still replying.
- **State:** `AgentState` (`agent-core/src/agent_state.rs`) has 20 fields in one flat list. The runner
  holds more, such as cancellation tokens and the wait budget.
- **Missing policy:** `SessionBuilder` restricts tools only when an `ExecutionPolicy` is given
  (`engine/src/session_builder/assembly.rs`, `root_toolset`). Without one, registered tools are not
  restricted.
- **Tool names in lists:** `agent-core/src/tool_alias.rs`, `agent-core/src/execution_policy.rs`, the
  IDE's `host_tools.rs` timeouts, and a `shell.exec` special case in `agent_runner/tool_run.rs`.
- **Unknown tools:** a name the session does not offer gets `PermissionDenied`, which misleads the model.
- **Broken tool JSON:** the OpenAI and Anthropic providers turn it into a non-retryable
  `ModelError::Protocol`, which fails the model request.
- **Secrets:** `SecretShieldBackend` scans every outgoing request. This stays.
- **Cache key:** `model-backend/src/backend/execution.rs` uses the run id, so each message in a chat
  gets a different key.
- **History:** the core cannot load past messages. The IDE flattens them into one text block
  (`promptHistory.ts`), which is why there are two compaction systems.
- **Model calls:** ordinary API providers are called from TypeScript by default. Some routes, Codex and
  GitHub Copilot use the core.
- **Tests:** about 2,160 test functions in the crates.

## Crates

| Crate | Replaces | Depends on |
|---|---|---|
| `protocol` | protocol, plus the shared interfaces | nothing |
| `runtime` | agent-core, runtime, engine, tool-api, supervision, session-store, workspace, extension-api | protocol |
| `context` | context, context-repo, skills | protocol, code-intelligence |
| `tools` | 10 tool crates, investigation | protocol, code-intelligence |
| `models` | model-backend, 7 providers | protocol |
| `code-intelligence` | languages, frameworks, repo model, analysis, health, findings, Git analysis, infrastructure, wiki, guidelines | nothing |
| `workflows` | workflow-core, workflow-runtime, specs, goals | protocol, runtime |
| `transports` | 4 transports | protocol, runtime |

The IDE, the daemon and `sdk/rust` put the pieces together. `sdk/rust` is the front door for other apps.

### Decision: the four interfaces live in `protocol`

`Host`, `Tool`, `Model` and `ConversationContext` are defined in `protocol`. **This corrects the
discussion**, where I said the runtime would define them. If it did, `context`, `tools` and `models`
would all have to depend on `runtime`, and context would not be separate.

**Cost:** `protocol` gains async interfaces. It must still contain no I/O, and `check-deps` keeps
enforcing that.

## Recipe

**What it does.** Turns any request into one shape and fills in defaults. It decides nothing and
starts nothing.

**State it owns.** None.

```rust
struct Recipe {
    conversation: ConversationId,
    message: UserMessage,
    models: ModelChoice,        // one model, or the models Auto may choose from
    credential: CredentialName, // a name, never the secret
    context: ContextDraft,      // labelled parts, see Context
    skill: Option<SkillGrant>,
    behaviour: Option<BehaviourName>, // where to start
    tools: Vec<ToolName>,
    mcp_servers: Vec<McpServer>,
    mode: Mode,                 // execute, plan, virtual
    limits: Limits,
    secrets: SecretPolicy,      // off, warn, mask, block
    parent: Option<RunId>,      // set for a sub-agent
}
```

**Why it is built this way.** Every app sends the same thing, so the planner has one input to check.
The IDE's `SessionRecipe` already proves the idea.

**What we rejected.** Letting each app build a session through many builder calls, as
`SessionBuilder` does. Nothing then holds the full request, so it cannot be shown or saved.

**Known weaknesses.** It is a wide structure that every new feature will want to extend.

## Planner

**What it does.** Checks that a request can run and writes down the rules for the run.

1. **Validate:** the models and tools exist, the limits make sense, and the provider does not run its
   own tools outside our control.
2. **Apply permissions:** what the recipe asks for, narrowed by the skill, mode and parent.
3. **Run hooks and validators** in a fixed order, the secret scan of the user's message included.
4. **Filter context:** drop parts whose tool was refused, then freeze the selection.
5. **Emit** `ExecutionPlanned` or `ExecutionRejected`.

**State it owns.** None. The saved event is the result.

```rust
struct Plan {
    run: RunId,
    conversation: ConversationId,
    tools: Vec<ToolRule>,       // allow, ask first or refuse, each with its reason
    mcp_servers: Vec<McpRule>,  // access applied to tools found after connecting
    context: ContextSelection,
    behaviours: Vec<BehaviourRule>, // which ones the model may change to
    models: ModelChoice,
    limits: Limits,
    completion: Vec<CompletionCheck>, // per behaviour, and for changed files
    secrets: SecretPolicy,
}

trait Hook {
    async fn review(&self, plan: &Plan) -> Verdict; // Keep, Narrow(..), Reject(reason)
}
```

A hook returns a narrowing, not a new plan, so it cannot grant anything.

A rule can depend on arguments, such as `run_command: allow, but ask for "git push"`. The executor
looks the answer up and makes no judgement.

**Why it is built this way.** Permission decisions are in one place, are the same for every app, and
can be read afterwards in the event.

**What we rejected.**
- *The planner judging every tool call.* Rejected in our discussion: once the checks pass, the run may
  proceed. Fixed rules cover the dangerous cases.
- *A broadcast event.* A listener could miss it, or two could run it. It is saved first and then given
  to one executor.

**Known weaknesses.**
- Matching commands is not a sandbox. A script can hide a `git push`.
- The planner cannot see MCP tools before connecting, so it can only give rules for them.

## Executor

**What it does.** Runs one plan to the end in five steps.

```rust
loop {
    step = match step {
        Step::PrepareTurn => prepare_turn(..).await,
        Step::AskModel    => ask_model(..).await,
        Step::RunTools    => run_tools(..).await,
        Step::CheckFinish => check_finish(..).await,
        Step::Finish      => return finish(..).await,
    };
}
```

| Step | What happens | Next |
|---|---|---|
| 1 Prepare turn | Add waiting messages, check limits, choose the model, get the input (this may compact), scan for secrets | 2, or 5 at a limit |
| 2 Ask model | Stream the reply and record it | 3 with tool calls, otherwise 4 |
| 3 Run tools | Check each call, run the allowed ones, record every result | 1 |
| 4 Check finish | Run the plan's completion checks | 5, or 1 with the reasons |
| 5 Finish | Record the outcome and free the conversation | end |

Each step is one file with two parts: `decide`, which has no I/O, and `carry_out`, which does.

**Interruptions.** Every step waits for its own work and for the inbox:

| Message | Effect |
|---|---|
| Cancel | Stop the current work, go to Finish |
| New user message | Stay in the inbox until the next Prepare; end an `agent_wait` early |
| Pause | Finish the current step, then hold |
| Permission answer | Continue the waiting call in step 3 |

**State it owns.** Only for the length of a run:

| Group | Holds | Changed by |
|---|---|---|
| `run` | Step, turn count, limits, last error, behaviours used | The loop |
| `pending_tools` | Calls in progress and waiting approvals | Step 3 |
| `inbox` | Messages waiting to be added | The inbox adds, step 1 removes |
| `children` | Sub-agents and their status | Step 3 |
| `usage` | Tokens, cost, tool calls | Steps 2, 3 and 4 |

Fields are private. Changes go through named methods, such as `usage.add_reply(..)`.

**Why it is built this way.** The loop reads like the description of the product. Splitting `decide`
from `carry_out` keeps today's ability to test decisions without a model.

**What we rejected.**
- *Keeping commands and effects as the visible structure.* It is well tested, but it hides the steps.
- *Starting tools during the reply.* It can save time, but "which step are we in?" then has two answers.

**Known weaknesses.**
- Several tool calls in one long reply start later than today. Measure this on recorded runs.
- With everything in one crate, the compiler no longer keeps I/O out of decisions. A check must fail
  when a `decide` file imports I/O.

## Sessions, ids and consistency

| Id | Lives for | Used for |
|---|---|---|
| `conversation_id` | The whole chat | History, context, cache key |
| `run_id` | One request | Plan, events, cost, cancel |

- The executor loads what it needs and saves as it goes. It keeps nothing after Finish.
- **One active run per conversation**, held by a lease that expires if the app crashes.
- **Version numbers:** each save names the version it was based on, and an outdated save is refused.
- **After a crash,** a tool call without a result is given the result "interrupted; it may have partly
  run", so the history stays valid and the model knows to check.
- **Shared services** (rate limits, MCP connections, stores) are passed in, never hidden globals.
- **Shared files:** an edit is refused when the file changed since that conversation read it. Commands
  can still change files without this check.

The conversation is stored by `context`, and the run's events by `runtime`. An entry is recorded in the
conversation first, and the run event refers to it, so the conversation is right if the two disagree.

## Context

**What it does.** Chooses, orders, stores and shortens everything the model sees, and reports how.

```text
context/src/
  parts/         XML files: base prompt, skills, behaviours, ...
  compose/       choose parts, order them, explain each choice
  conversation/  message history, saved and versioned
  compaction/    when and how to shorten
  inspect/       the build report
```

**State it owns.** The conversation: full history, compactions, version, and personal prompt edits.

```rust
trait ConversationContext {
    async fn record(&mut self, entry: Entry) -> Result<()>;
    async fn next_input(&mut self, model: &ModelInfo, behaviour: &BehaviourName) -> Result<ModelInput>;
}
```

The runtime knows only these two calls. `next_input` takes the model because the input has to fit it.

### Parts

```xml
<context name="deep-research" extends="main">
  <include part="working-method"/>
  <include part="editing-rules" needs="apply_changes"/>
  <slot name="skills"/>
  <slot name="repository" max-chars="6000"/>
</context>
```

- XML has only text, includes, slots and `needs`. Any other logic is Rust; otherwise the XML becomes a
  second programming language.
- A slot is filled by a named Rust provider, such as repository facts.
- A test saves the full input for each context, so a wording change is visible in review.

### Order and cache

1. Base prompt
2. Skill
3. Behaviour
4. Tools, in a fixed order
5. History, which only grows
6. Facts that change, such as the open file

The provider's cache works only when the start of a request is identical to an earlier one, so nothing
that changes may come before the history. The cache key is the conversation id. Changing the model,
skill, behaviour or tools breaks the cache, and the build report says so.

### Compaction

| Window used | What happens |
|---|---|
| 70% | Prepare a summary in the background |
| 85% | Halt inside step 1, show "Compacting", apply the summary, continue |
| Summary fails | Shorten old tool output and drop old messages, and report it |

- The result is saved, so later runs build the same input.
- The user can cancel during the halt.
- A tool call and its result are never separated.
- Summaries use a `Model` passed in from outside and go through the same secret scan.

The core never waits for a summary today, so this is a deliberate change.

### Build report

Every input produces a list of parts with size, source and reason (included, refused by the plan,
edited by the user), which messages were summarised, and what changed since the last input.

### Personal edits

An edit is stored on the user's machine with the part's name and a fingerprint of the default it
replaced. If the default changes, both versions are shown. Permissions are never expressed in prompt
text, so an edit can make the agent worse but cannot give it more access.

**Why it is built this way.** One owner means one answer to "what did the model see, and why?".

**What we rejected.**
- *Finishing the context before planning.* It could mention tools the plan then refuses.
- *Ending the run when the window is full.* Running commands, sub-agents and limits would have to be
  moved to a new run.

**Known weaknesses.**
- Token counts are often estimates.
- Every summary loses detail.
- Personal edits can make a bug report hard to reproduce. The build report must show them.

## Tools

**What it does.** Everything the model can do, in one crate, with one folder per tool.

```text
tools/src/
  files/ commands/ git/ code/ web/ mcp/ reverse/ guides/
```

**State it owns.** None in most tools. Background jobs and debug sessions are kept per conversation.

```rust
trait Tool {
    fn spec(&self) -> ToolSpec;
    async fn run(&self, call: ToolCall, cx: &ToolContext) -> ToolOutcome;
}

struct ToolSpec {
    name: ToolName,
    description: Text,
    arguments: Schema,
    access: Access, // ReadFiles, WriteFiles, RunCommands, Network, AskUser
    timeout: Timeout,
    old_names: Vec<ToolName>,
}
```

`Access` replaces the lists of tool names. A skill grants access kinds, individual tools, or both.

### One path for every call

**find → parse → validate → permit → run → report.** This path is in the runtime, so no tool can skip it.

| Problem | What happens |
|---|---|
| Old name | Runs under the current name |
| Unknown name | Refused, with the closest names |
| Broken JSON | Repaired only when there is one possible reading |
| Wrong type, such as `"5"` for `5` | Converted when nothing is lost |
| Missing or invalid field | Refused, naming the field |
| Any malformed call that writes files or runs commands | **Always refused**, with the expected format |
| Same bad call twice | Refused, with a correct example |
| Same bad call three times | The tool is refused for the rest of the run |

The tool stays in the list sent to the model even then, because changing the list breaks the cache.

**Why it is built this way.** A new tool declares its own access, so a read-only skill blocks a new
writing tool without anyone updating a list.

**What we rejected.**
- *The app owning the tools.* Every new app would have to build its own file and command tools.
- *Repairing write calls.* A reply that was cut off could be completed into a half-written file.

**Known weaknesses.** Moving the IDE's TypeScript tools is the largest piece of work here. Both
versions exist until each move is finished.

## Host

The part each app provides:

```rust
trait Host {
    async fn ask_user(&self, question: Question) -> Option<Answer>;
    async fn approve(&self, call: &ToolCall) -> Approval;
    async fn credential(&self, name: &CredentialName) -> Option<Secret>;
    fn show_progress(&self, update: Progress);
}
```

An app without a screen returns no answers. Question tools are then not offered, and "ask first" means
refused.

## Models

**What it does.** Translates between our model input and each provider's format.

**State it owns.** Only shared health information, such as rate limits.

```rust
trait Model {
    async fn reply(&self, input: ModelInput, events: ReplyEvents) -> Result<Reply, ModelError>;
}
```

- Retries, timeouts and usage are handled once for all providers.
- A malformed tool call is part of the `Reply`, so it can be refused without failing the run.
- The credential is requested from the host just before the call.
- When Auto chooses between models, it does so in step 1, before `next_input`.
- A provider that runs its own tools is rejected by the planner, as the core does today with
  `BackendManagedTools`.

**Why it is built this way.** An app that embeds the core can call a model without provider code.

**What we rejected.** Keeping `pi-ai` in the IDE. It is less work, but leaves two implementations.

**Known weaknesses.** Following provider changes becomes our job. Mistral retries and OpenRouter usage
recovery must be moved from TypeScript.

## Behaviours

**What it is.** A behaviour is how the agent works right now: build, analyse, debug, review. It is a
section of the context, and the model can change it during a run by calling a tool. The context is then
composed again.

| | Skill | Behaviour | Approach guide |
|---|---|---|---|
| Answers | What may this agent do? | How does it work now? | How is this one problem solved? |
| Chosen by | The user or app | The model, or the recipe at the start | A trigger or the model |
| Lasts | The whole run | Until the next change | Added once to the history |
| Permissions | Sets the maximum | Can only narrow them | None |

A behaviour is an XML file in `context/src/parts/behaviours/`:

```xml
<behaviour name="debug" use-when="something fails and the cause is unknown">
  <include part="find-the-cause-first"/>
  <include part="command-rules" needs="run_command"/>
  <slot name="recent-failures"/>
  <keep-in-history>errors, check results</keep-in-history>
  <finish-check>original-failure-is-gone</finish-check>
</behaviour>
```

### Changing it

1. The model calls `change_behaviour` with the new behaviour, the reason, and a short brief: what it
   found and what comes next.
2. The runtime checks that the plan allows this behaviour, and records the reason.
3. At the next Prepare step, `next_input` composes the context again: base prompt, skill, **new
   behaviour**, tools, history, changing facts.
4. The build report shows what was added and removed.

The history and the brief stay, so the model does not lose what it learned.

### Rules

- **The plan lists the allowed behaviours.** They all stay within the skill's permissions, so a change
  never needs a new plan. An "analyse only" request does not list `build`.
- **The tool list sent to the model stays the same.** A tool the behaviour does not allow is refused.
- **Finish checks follow the work, not the current behaviour.** If files changed, the build checks
  apply, even when the model has moved to `analyse` since.
- **Changing to the current behaviour does nothing.** Repeated switching back and forth is treated as a
  lack of progress by supervision.

### Cost

The behaviour comes before the history, so a change breaks the cache and the next request is processed
in full. Compaction breaks it too, so when the window is already past 70%, both happen together.

**What we rejected.** Adding the new behaviour at the end of the history. It keeps the cache, but the old
instructions stay and the two can contradict each other.

**Known weaknesses.** The model may choose badly or switch too often. The build report and events must
show each change and its cost.

### What happens to today's profiles

They are replaced. Instructions and finish checks move to behaviours; permissions and limits move to the
skill and the plan. Loop rules that still matter become fixed plan rules or part of supervision. Existing
profile files need a conversion, and workflows use them, so this must be checked in stage 4.

## Supervision, sub-agents and workflows

- **Supervision** watches for repeated failure and lack of progress. It can add advice or stop the run.
- **A sub-agent** gets its own recipe, plan and conversation. Its plan can only be narrower than its
  parent's, and the parent receives only its answer.
- **A workflow step** is one run. `workflows` decides what runs next and never calls a model or tool.
- **Approach guides and skills** loaded during a run are recorded as conversation entries, never added
  to the start of the input.

## Decisions visible in the code

Every component's `mod.rs` starts with the headings used here: **What it does, State it owns, Why it is
built this way, What we rejected, Known weaknesses.** `xtask` gains a check that fails when one is
missing. The check can prove that the text exists, not that it is true, so reviews still matter.

While running, each refusal, repair, compaction and stop records its reason in an event.

## Checks against the project principles

| Principle | Effect |
|---|---|
| Pure decisions stay separate from I/O | Kept, but `check-deps` must change: it protects crates that will be merged |
| Observable behaviour uses the event protocol | Kept, with new events for plans, reports and reasons |
| The harness controls tool execution | Strengthened |
| Extensions use the compile-time API | Kept, through `Tool` and `Model` in `protocol` |

`project.md` must be updated, because it names crates that will no longer exist.

## Building it

Build one thin path through every part, then widen it. The new crates sit beside the old ones, and a
switch in the IDE chooses between them.

| Stage | Contents | Done when |
|---|---|---|
| 1 Read-only chat | Recipe, planner, five steps, real history, read and search tools, one provider, build report | You can follow a message through the code, and use the chat |
| 2 Editing | Edit and command tools, approvals, bad-call rules, file-change check | A normal coding task works |
| 3 Long work | Compaction, behaviours, personal prompt edits | A run continues past a full window and can change behaviour |
| 4 Whole agent | Completion checks, supervision, sub-agents, workflows | Existing workflows run on it |
| 5 Finish | Remaining tools and providers; merge `code-intelligence`; delete the old crates | The old core is gone |

After stage 1 we decide whether to continue. If the new code is not clearly easier to read, we stop there.

Tool order: read and search, edit, commands and checks, then `apply_changes`. Provider order: Anthropic,
OpenAI, then the others.

## Risks

- **Stopping halfway leaves two cores.** After stage 2, new features go only into the new core. Each
  stage deletes the old code it replaces once nothing uses it.
- **Lost behaviour.** The old code contains many small fixes. Move code and its tests; do not rewrite
  from memory.
- **Slower builds.** Bigger crates may rebuild more slowly. Measure before merging `code-intelligence`.
- **Old conversations** have only text turns. They must load as plain messages.
- **Workflows depend on today's internals** more than the chat does. Stage 4 may need its own design.
- **0001 and 0003 are still open** and change the same areas. Finish or close them first.

## Not part of this

- Project-shared prompts. They come after personal edits, and need approval before first use because a
  cloned repository could contain them.
- Creating new contexts from the IDE.
- A sandbox for commands.
- New providers, tools or workflow features.

## Open questions

1. **May the model change to a behaviour that edits files without asking?** Recommended: yes, when the
   plan allows it. The plan already decided what is permitted.
