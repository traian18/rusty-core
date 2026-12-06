//! Provider-agnostic tool descriptors, policy, calls, and results.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ids::{ToolCallId, ToolId};

/// Permissions supplied by the application, separately from model instructions.
/// An empty allowlist grants no tools. Missing fields fail deserialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPolicy {
    pub mode: ExecutionMode,
    pub enabled_tools: Vec<String>,
    pub allowed_mcp_servers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Execute,
    Plan,
    Virtual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub id: ToolId,
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PermissionMode {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolPolicy {
    pub permission: PermissionMode,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCapability {
    pub descriptor: ToolDescriptor,
    pub policy: ToolPolicy,
    pub delegatable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentToolset {
    pub tools: HashMap<ToolId, ToolCapability>,
}

impl AgentToolset {
    /// Returns enabled descriptors in stable `ToolId` order.
    pub fn enabled_descriptors(&self) -> Vec<&ToolDescriptor> {
        let mut enabled: Vec<_> = self
            .tools
            .iter()
            .filter(|(_, capability)| capability.policy.enabled)
            .collect();
        enabled.sort_by_key(|(id, _)| **id);
        enabled
            .into_iter()
            .map(|(_, capability)| &capability.descriptor)
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: ToolCallId,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub call_id: ToolCallId,
    pub output: serde_json::Value,
    pub is_error: bool,
    /// Structured facts about the result for the harness, never shown to
    /// the model (see [`ToolHint`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<ToolHint>,
}

impl ToolResult {
    /// A result with no hints.
    pub fn new(call_id: ToolCallId, output: serde_json::Value, is_error: bool) -> Self {
        Self {
            call_id,
            output,
            is_error,
            hints: Vec::new(),
        }
    }

    pub fn with_hints(mut self, hints: Vec<ToolHint>) -> Self {
        self.hints = hints;
        self
    }
}

/// A structured fact a tool (or the host) attaches to its result so the
/// harness need not parse the output text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolHint {
    /// The edit introduced a violation of a project guideline rule.
    GuidelineViolation {
        rule: String,
        path: String,
        /// `error` or `warning`.
        severity: String,
    },
    /// The result delivers an approach guide (a model load or a helper's
    /// choice), so the run counts it as delivered.
    ApproachDelivered {
        id: String,
        version: u32,
        #[serde(default)]
        condensed: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResultSummary {
    pub has_error: bool,
    pub output_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToolError {
    ExecutionFailed,
    PermissionDenied,
    Timeout,
    Internal,
    /// Refused by the harness (behavior profile scope, limits, or a rule)
    /// before execution. `reason` is shown to the model as the result.
    Denied {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolProgress {
    pub status: String,
    pub fraction: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capability(id: ToolId, enabled: bool) -> ToolCapability {
        ToolCapability {
            descriptor: ToolDescriptor {
                id,
                name: id.to_string(),
                description: "test".into(),
                input_schema: serde_json::json!({}),
            },
            policy: ToolPolicy {
                permission: PermissionMode::Allow,
                enabled,
            },
            delegatable: false,
        }
    }

    #[test]
    fn results_without_hints_keep_their_old_wire_shape() {
        let call_id = ToolCallId::new();
        let result = ToolResult::new(call_id, serde_json::json!("ok"), false);
        let json = serde_json::to_value(&result).unwrap();
        assert!(json.get("hints").is_none());
        let old = serde_json::json!({"call_id": call_id, "output": "ok", "is_error": false});
        let back: ToolResult = serde_json::from_value(old).unwrap();
        assert!(back.hints.is_empty());
    }

    #[test]
    fn hints_are_tagged_by_kind() {
        let result =
            ToolResult::new(ToolCallId::new(), serde_json::json!("ok"), false).with_hints(vec![
                ToolHint::GuidelineViolation {
                    rule: "limits".into(),
                    path: "src/a.rs".into(),
                    severity: "error".into(),
                },
                ToolHint::ApproachDelivered {
                    id: "split-long-function".into(),
                    version: 2,
                    condensed: false,
                },
            ]);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["hints"][0]["kind"], "guideline_violation");
        assert_eq!(json["hints"][1]["kind"], "approach_delivered");
        let back: ToolResult = serde_json::from_value(json).unwrap();
        assert_eq!(back.hints, result.hints);
    }

    #[test]
    fn enabled_descriptors_exclude_disabled_and_are_stable() {
        let first = ToolId::from_uuid(uuid::Uuid::from_u128(1));
        let second = ToolId::from_uuid(uuid::Uuid::from_u128(2));
        let disabled = ToolId::from_uuid(uuid::Uuid::from_u128(3));
        let toolset = AgentToolset {
            tools: HashMap::from([
                (second, capability(second, true)),
                (disabled, capability(disabled, false)),
                (first, capability(first, true)),
            ]),
        };
        let enabled = toolset.enabled_descriptors();
        assert_eq!(
            enabled.iter().map(|tool| tool.id).collect::<Vec<_>>(),
            vec![first, second]
        );
    }
}
