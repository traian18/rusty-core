//! Behavior profiles: what an agent is told, which tools it may use, and how
//! its loop is bounded (`BEHAVIOR_LAYER_DESIGN.md`).
//!
//! Pure, like the rest of the core. `transitions.rs` consults the agent's
//! [`BehaviorState`] when it builds requests and admits tool calls.

mod children;
mod compiler;
mod default;
mod definition;
mod registry;
mod rules;
mod state;

pub use children::{
    ChildBehaviorResolver, ChildPolicyError, InheritParentProfile, PolicyChildBehaviorResolver,
};
pub use compiler::{compile, CompiledProfile, ProfileIssue, ProfileValidationError};
pub use default::{
    default_profile, default_profile_definition, DEFAULT_PROFILE_ID, RESERVED_PROFILE_PREFIX,
};
pub use definition::{
    Action, ArgMatch, BehaviorProfile, CallOutcome, ChildPolicy, Comparison, CompletionGate,
    Condition, DefinitionStatus, ErrorPolicy, EvaluatorSpec, ExecutionOverlay, GateCheck, Inject,
    InstructionMode, Instructions, Limits, NameMatch, OnExhausted, Placement, ProfileId,
    ProfileRef, ReasoningEffortSetting, Rule, RuleEvent, SinceLastCall, Supervision, ToolCount,
    ToolOverride, ToolPermission, ToolScope, BEHAVIOR_SCHEMA_VERSION,
};
pub use registry::{ProfileRegistry, ProfileRegistryError, ProfileSource};
pub use rules::{
    final_status, merge_patch, system_reminder, FiredRule, Injection, ResultRewrite, RuleOutcome,
    RuleStop, ToolDecision, ToolEvent,
};
pub use state::{
    AdviceState, ApproachLedger, BehaviorRestoreError, BehaviorState, CallStreak, DeliveredGuide,
    EnteredFrom, ExecutedCall, PendingAdvice, RunCounters, TurnPlan, ADVICE_COOLDOWN_CALLS,
    FINAL_TURN_GRACE, MAX_ADVICE_PER_RUN, MAX_ADVICE_SENDBACKS, MAX_SWITCHES_PER_RUN,
};

/// JSON Schema of the profile document, for editors.
pub fn profile_json_schema() -> schemars::schema::RootSchema {
    schemars::schema_for!(BehaviorProfile)
}

#[cfg(test)]
mod tests;
