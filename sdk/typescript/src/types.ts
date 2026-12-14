/**
 * Wire-protocol types for harnessd protocol v2.
 *
 * These types mirror the Rust types in `crates/harness-protocol/src/{rpc,events,commands,ids,tools}.rs`
 * exactly, including serde's default externally tagged enum representation.
 * This is a hand-authored mirror pending protocol code generation (SDK-201).
 */

export const PROTOCOL_VERSION = 2 as const;

// IDs are UUID strings on the wire.
export type SessionId = string;
export type AgentId = string;
export type RunId = string;
export type RequestId = string;
export type ToolCallId = string;
export type ToolId = string;
export type MessageId = string;
export type EventId = string;
export type PermissionId = string;
export type CommandId = string;
export type Timestamp = string;

export interface Attachment {
  mime_type: string;
  /** Exact serde_json representation of Rust `Vec<u8>`. */
  data: number[];
}

export interface UserInput {
  text: string;
  attachments: Attachment[];
}

export type PermissionDecision = "Approved" | "Denied";

export interface AgentError {
  message: string;
  code: string;
  details?: unknown;
}

export type AgentStatus =
  | "Idle"
  | "PreparingContext"
  | "WaitingForBackend"
  | "Streaming"
  | "Executing"
  | "WaitingForPermission"
  | "WaitingForChildren"
  | "Verifying"
  | "Paused"
  | "Completed"
  | "Cancelled"
  | "Failed";

export interface ToolDescriptor {
  id: ToolId;
  name: string;
  description: string;
  input_schema: unknown;
}

export type PermissionMode = "Allow" | "Ask" | "Deny";

export interface ToolPolicy {
  permission: PermissionMode;
  enabled: boolean;
}

export interface ToolCapability {
  descriptor: ToolDescriptor;
  policy: ToolPolicy;
  delegatable: boolean;
}

/** Rust `HashMap<ToolId, ToolCapability>` serializes as a JSON object. */
export interface AgentToolset {
  tools: Record<ToolId, ToolCapability>;
}

/**
 * How to reach an MCP server. Mirrors
 * `harness_protocol::mcp::McpTransportSpec`.
 */
export type McpTransportSpec =
  | {
      kind: "stdio";
      command: string;
      args?: string[];
      env?: Record<string, string>;
      cwd?: string | null;
    }
  | {
      kind: "http";
      url: string;
      /** Extra request headers — where an `Authorization` goes. */
      headers?: Record<string, string>;
    };

/**
 * Connection spec for one MCP server, connected when the session that
 * requests it starts. Mirrors `harness_protocol::mcp::McpServerSpec`
 * field-for-field — see `crates/harness-protocol/src/mcp.rs`.
 *
 * The flat `command`/`args`/`env`/`cwd` fields are the original shape, from
 * when stdio was the only transport, and still describe a stdio server when
 * `transport` is absent. When `transport` is present it wins and the flat
 * fields are ignored. Prefer setting `transport` on new code.
 */
export interface McpServerSpec {
  name: string;
  transport?: McpTransportSpec | null;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  cwd?: string | null;
  request_timeout_secs?: number | null;
}

/**
 * Which directories a session scans for `SKILL.md` files. Mirrors
 * `harness_protocol::skills::SkillsSpec` — see
 * `crates/harness-protocol/src/skills.rs`.
 *
 * There is no workspace root here on purpose: `create_session` already
 * carries one, and `include_workspace_dir` selects whether to scan
 * `<that root>/.harness/skills`.
 */
export interface SkillsSpec {
  /**
   * Scan `$HOME/.harness/skills`. Defaults to `false` over the wire — the
   * daemon's home directory is not the caller's, so loading the operator's
   * personal skills is an explicit choice.
   */
  include_user_dir?: boolean;
  /** Scan `<workspace_root>/.harness/skills`. Defaults to `true`. */
  include_workspace_dir?: boolean;
  /** Extra roots, scanned after the user and workspace folders so they win on a name collision. */
  roots?: string[];
  /** Include the harness's bundled approach guides, scanned first. Defaults to `false`. */
  include_bundled?: boolean;
  /** Labelled folders scanned last, in order (a later one wins). */
  layers?: SkillLayerSpec[];
  /** The session's languages; approach guides naming other languages are not listed. */
  languages?: string[];
}

/** One labelled skills folder. Mirrors `rusty_protocol::skills::SkillLayerSpec`. */
export interface SkillLayerSpec {
  path: string;
  source: "user" | "workspace" | "repository";
}

/**
 * Bounds on approach guide delivery. Mirrors
 * `rusty_protocol::approaches::ApproachSettings`; omitted fields take the
 * defaults (host delivery on, 3 deliveries, 3,000 tokens, built-in find).
 */
export interface ApproachSettings {
  host_delivery?: boolean;
  max_host_deliveries?: number;
  max_tokens?: number;
  /** The host provides `approach.find` itself (a helper model). */
  host_find?: boolean;
}

export type ApproachSource = "bundled" | "user" | "workspace" | "explicit" | "repository";
/** How a guide reached the model. */
export type DeliveryTrigger = "step" | "signal" | "guideline" | "model" | "helper";
export type WithheldReason = "budget" | "already_delivered" | "out_of_scope" | "unknown_id";
export type RunOutcomeKind = "passed" | "failed" | "stalled";

/** A structured fact on a tool result for the harness, never shown to the model. */
export type ToolHint =
  | { kind: "guideline_violation"; rule: string; path: string; severity: string }
  | { kind: "approach_delivered"; id: string; version: number; condensed?: boolean }
  /** The call changed these files, even when its result is an error (a combined edit-and-check whose check failed). */
  | { kind: "files_changed"; paths: string[] }
  /** The call ran one of the project's own checks; `narrowed` when it ran only one test or file. */
  | { kind: "check_ran"; check: string; passed: boolean; narrowed?: boolean };

export interface ToolCall {
  id: ToolCallId;
  name: string;
  arguments: unknown;
}

export interface ToolProgress {
  status: string;
  fraction: number;
}

export interface ToolResultSummary {
  has_error: boolean;
  output_preview: string;
  /** The result's hints, for observers of the event; absent when there are none. */
  hints?: ToolHint[];
}

export interface PermissionRequest {
  id: PermissionId;
  tool_call: ToolCall;
  agent_id: AgentId;
}

export interface AgentUsageSnapshot {
  timestamp: string;
  [key: string]: unknown;
}

export type EventVisibility = "User" | "Developer" | "Internal";
export type AgentOutcome = "Success" | "Cancelled" | "Failed";

export type ContextUnavailableReason = "unknown_model_window" | "unusable_input_budget" | "model_window_mismatch";
export type ContextAvailability =
  | { available: { estimated_input_tokens: number; input_budget: number; model_window: number; remaining_input_tokens: number; usage_percent: number } }
  | { unavailable: { reason: ContextUnavailableReason } };
export type CompactionType = "standard" | "background_summary";
export type CompactionOutcome = "success" | "failure" | "cancelled";

export type AgentEvent =
  | { StateChanged: { from: AgentStatus; to: AgentStatus } }
  | { RunStarted: { run_id: RunId } }
  | { BackendRequestStarted: { request_id: RequestId } }
  | { ContextRequestStarted: { request_id: RequestId; request_start_order: number; model: string | null } }
  | { ContextUpdated: { request_id: RequestId; request_start_order: number; model: string | null; availability: ContextAvailability; compaction_started: boolean; compaction_ended: boolean } }
  | { CompactionStarted: { request_id: RequestId; request_start_order: number; operation_id: string; compaction_type: CompactionType; before_estimated_input_tokens?: number; compaction_started: boolean; compaction_ended: boolean } }
  | { CompactionFinished: { request_id: RequestId; request_start_order: number; operation_id: string; compaction_type: CompactionType; outcome: CompactionOutcome; before_estimated_input_tokens?: number; after_estimated_input_tokens?: number; compaction_started: boolean; compaction_ended: boolean } }
  /** Opt-in, ephemeral effective request trace; redact before persistence. */
  | { ModelRequestPrepared: { request: Record<string, unknown> } }
  | { AssistantMessageStarted: { message_id: MessageId } }
  | { AssistantTextDelta: { message_id: MessageId; delta: string } }
  | { ReasoningDelta: { message_id: MessageId; delta: string } }
  | { AssistantMessageCompleted: { message_id: MessageId } }
  | { ToolCallRequested: { call: ToolCall } }
  | { ToolCallStarted: { call_id: ToolCallId } }
  | { ToolCallProgress: { call_id: ToolCallId; progress: ToolProgress } }
  | { ToolCallCompleted: { call_id: ToolCallId; result: ToolResultSummary } }
  | { PermissionRequested: { request: PermissionRequest } }
  /** The request's system prompt and/or tools differ from the previous request of the run, so its prompt cache missed. */
  | { PromptPrefixChanged: { run_id: RunId; request_id: RequestId; changed: ("system_prompt" | "tools")[] } }
  | { UsageUpdated: { usage: AgentUsageSnapshot } }
  | { ChildAgentSpawned: { agent_id: AgentId } }
  | { ChildAgentCompleted: { agent_id: AgentId; outcome: AgentOutcome } }
  | { Failed: { error: AgentError } }
  | { Completed: { outcome: AgentOutcome } }
  /** A behavior-profile rule fired. `profile` is `id@revision`. */
  | {
      BehaviorRuleFired: {
        profile: string;
        rule_id: string;
        event: string;
        action: string;
      };
    }
  /** Harness-authored context was added for the model. */
  | { ContextInjected: { source: string; placement: string; chars: number } }
  /** The harness refused a tool call before execution. */
  | {
      ToolCallDenied: {
        call_id: ToolCallId;
        rule_id: string | null;
        reason: string;
      };
    }
  /** The completion gate checked a proposed final answer. */
  | {
      CompletionGateEvaluated: {
        attempt: number;
        passed: boolean;
        continuing: boolean;
        failed_checks: string[];
      };
    }
  /** The agent's behavior profile changed (`id@revision`). */
  | { ProfileChanged: { from: string; to: string } }
  /** The run monitor saw a signal reach a level: a counter (calls, failed
   * edits, tokens since the last edit, ...) or a decision point (a dropped
   * plan, a final answer that is not done). */
  | {
      SupervisionSignal: {
        /** e.g. `failed_edits`, `todos_cancelled`. */
        signal: string;
        /** What was counted, e.g. `reads:src/a.ts`. */
        key: string;
        value: number;
        level: "note" | "advise" | "stop";
        /** The note on the tool result, or for a decision point a description for the supervisor. */
        message: string;
        decision_point: boolean;
      };
    }
  /** The supervisor (the run's own model, asked a review question on the
   * run's own request) answered. `steer` and `replan` reach the run as a
   * message; a blocking review held a final answer meanwhile. */
  | {
      SupervisorAdvised: {
        signal: string;
        verdict: "on_track" | "steer" | "replan" | "decide" | "blocked" | "error";
        message: string;
        blocking: boolean;
      };
    }
  /** A message the user sent with `steer` while the run worked joined its conversation: the run's
   * next model request includes it. */
  | { UserInputDelivered: { message_id: string; text: string } }
  /** A run's approach guide catalog was built: guides in scope and files that failed to load. */
  | { ApproachCatalogReady: { guides: number; problems: { path: string; reason: string }[] } }
  /** An approach guide reached the model; `text` is exactly what it received. */
  | {
      ApproachGuideDelivered: {
        id: string;
        version: number;
        source: ApproachSource;
        trigger: DeliveryTrigger;
        /** The signal, `rule:path`, or step id that fired it; empty for a model load. */
        detail: string;
        tokens: number;
        condensed: boolean;
        text: string;
      };
    }
  /** A matching approach guide was not delivered. */
  | { ApproachGuideWithheld: { id: string; trigger: DeliveryTrigger; reason: WithheldReason } }
  /** How a run that received a guide ended; one per delivery, when the run settles. */
  | {
      ApproachGuideOutcome: {
        id: string;
        version: number;
        hash: string;
        trigger: DeliveryTrigger;
        model: string | null;
        outcome: RunOutcomeKind;
        failed_checks_after: number;
        signals_after: number;
      };
    };

export interface AgentEventEnvelope {
  event_id: EventId;
  session_id: SessionId;
  agent_id: AgentId;
  parent_agent_id: AgentId | null;
  run_id: RunId | null;
  agent_sequence: number;
  session_sequence: number | null;
  timestamp: Timestamp;
  visibility: EventVisibility;
  event: AgentEvent;
}

export interface ProtocolCapabilities {
  execution_policy?: boolean;
  resumable_subscribe: boolean;
  lifecycle_commands: boolean;
  typed_errors: boolean;
  mutation_admission: boolean;
  session_restore: boolean;
  event_gap_signals: boolean;
  durable_idempotency: boolean;
  pause_resume: boolean;
  /** `configure_execution` mutations are accepted. */
  configure_execution?: boolean;
  /** Agents run under behavior profiles and emit behavior events. */
  behavior_profiles?: boolean;
}

export interface MutationMetadata {
  command_id: CommandId;
  session_id: SessionId;
  run_id: RunId | null;
  expected_session_revision: number | null;
  trace_id: string | null;
}

export type ReasoningEffort = "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra";

export type ResponseFormat =
  | { type: "text" }
  | { type: "json_object" }
  | { type: "json_schema"; name: string; schema: unknown; strict?: boolean };

/**
 * Mirrors `harness_protocol::backend::ExecutionParams`. Every field is
 * optional: an absent field means "keep the current value" in a
 * `configure_execution` update (and "use the provider's default" at session
 * creation), not "clear it".
 */
export interface ExecutionParams {
  model?: string;
  max_tokens?: number;
  temperature?: number;
  stop_sequences?: string[];
  reasoning_effort?: ReasoningEffort;
  extended_thinking?: boolean;
  response_format?: ResponseFormat;
  provider_options?: unknown;
}

export type MutationCommand =
  | { type: "prompt"; payload: UserInput }
  | { type: "steer"; payload: UserInput }
  | { type: "follow_up"; payload: UserInput }
  | { type: "cancel" }
  | { type: "pause" }
  | { type: "resume" }
  | {
      type: "resolve_permission";
      payload: { id: PermissionId; decision: PermissionDecision };
    }
  /** Applies from the root agent's next model request, even mid-run. */
  | { type: "configure_execution"; payload: { params: ExecutionParams } }
  | { type: "close_session" };

export type AdmissionResult =
  | { type: "accepted" }
  | { type: "accepted_started"; payload: { run_id: RunId } }
  | {
      type: "accepted_queued";
      payload: { run_id: RunId; position: number };
    }
  | { type: "accepted_applied" }
  | { type: "duplicate"; payload: { original: AdmissionResult } }
  | {
      type: "rejected_conflict";
      payload: { current_session_revision: number };
    }
  | { type: "rejected_closed" }
  | { type: "rejected_invalid_state"; payload: { reason: string } }
  | { type: "rejected_capacity"; payload: { limit: string } };

export type RpcErrorCategory =
  | "protocol"
  | "validation"
  | "not_found"
  | "conflict"
  | "capacity"
  | "lifecycle"
  | "persistence"
  | "integration"
  | "internal";

export interface RpcErrorPayload {
  code: string;
  category: RpcErrorCategory;
  retryable: boolean;
  message: string;
  details?: unknown;
  trace_id?: string;
  run_id?: RunId;
  provider_request_id?: string;
}

export interface SessionSummaryWire {
  session_id: SessionId;
  title: string;
  backend_name: string | null;
  updated_at: Timestamp;
  restorable: boolean;
}

export type RpcRequestBody =
  | { type: "hello"; payload: { protocol_version: number } }
  | {
      type: "create_session";
      payload: {
        execution_policy?: ExecutionPolicy;
        workspace_root: string;
        integration: string;
        integration_config: unknown;
        toolset: AgentToolset;
        mcp_servers?: McpServerSpec[];
        skills?: SkillsSpec | null;
        approaches?: ApproachSettings | null;
      };
    }
  | {
      type: "mutate";
      payload: { metadata: MutationMetadata; command: MutationCommand };
    }
  | { type: "list_sessions" }
  | {
      type: "restore_session";
      payload: {
        session_id: SessionId;
        workspace_root: string;
        toolset: AgentToolset;
      };
    }
  | { type: "snapshot" }
  | { type: "subscribe"; payload: { since_seq: number | null } };

export interface RpcRequest {
  id: number;
  session_id: SessionId | null;
  body: RpcRequestBody;
}

export type SessionSnapshotWire = Record<string, unknown>;

export type RpcResponseBody =
  | {
      type: "hello";
      payload: {
        protocol_version: number;
        capabilities: ProtocolCapabilities;
      };
    }
  | { type: "session_created"; payload: { session_id: SessionId } }
  | { type: "session_restored"; payload: { session_id: SessionId; session_revision: number } }
  | { type: "sessions_listed"; payload: { sessions: SessionSummaryWire[] } }
  | {
      type: "admission";
      payload: {
        metadata: MutationMetadata;
        result: AdmissionResult;
        session_revision: number;
      };
    }
  | { type: "snapshot"; payload: SessionSnapshotWire }
  | { type: "event"; payload: AgentEventEnvelope }
  | {
      type: "event_gap";
      payload: {
        session_id: SessionId;
        last_delivered_sequence: number;
        dropped: number;
        cursor_expired: boolean;
      };
    }
  | { type: "ack" }

  | { type: "failure"; payload: RpcErrorPayload };

export interface RpcResponse {
  id: number | null;
  body: RpcResponseBody;
}

export function isKnownRpcResponseBody(body: RpcResponseBody): body is RpcResponseBody {
  return [
    "hello",
    "session_created",
    "session_restored",
    "sessions_listed",
    "admission",
    "snapshot",
    "event",
    "event_gap",
    "ack",

    "failure",
  ].includes(body.type);
}

/** Skill grants intersected with harness mode restrictions. Empty lists grant nothing. */
export interface ExecutionPolicy {
  mode: "execute" | "plan" | "virtual";
  enabled_tools: string[];
  allowed_mcp_servers: string[];
}
