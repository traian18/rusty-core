//! `approach.find`: the guides that best match a described situation, by
//! shared words. Returns ids and "use when" lines, never bodies.

use async_trait::async_trait;
use rusty_protocol::approaches::ApproachSettings;
use rusty_tool_api::{
    CancellationToken, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput, ToolResult,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::ranking::rank;
use crate::{approach_index, CatalogHandle};

pub const APPROACH_FIND: &str = "approach.find";
/// The most matches one call returns.
pub const MAX_MATCHES: usize = 3;

/// Input for the `approach.find` tool.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ApproachFindInput {
    /// One or two sentences on what you are doing and what is going wrong,
    /// e.g. "the same test still fails after two fixes".
    pub situation: String,
}

pub struct ApproachFindTool {
    catalog: CatalogHandle,
}

impl ApproachFindTool {
    pub fn new(catalog: impl Into<CatalogHandle>) -> Self {
        Self {
            catalog: catalog.into(),
        }
    }
}

#[async_trait]
impl ToolExecutor for ApproachFindTool {
    fn descriptor(&self) -> ToolDescriptor {
        let schema = schemars::schema_for!(ApproachFindInput);
        ToolDescriptor {
            id: ToolId::new(APPROACH_FIND),
            name: "Find approach guides".to_string(),
            description: "Search every approach guide for your situation. Returns up to three \
                 matching guide ids with when each applies; read one with approach.load."
                .to_string(),
            input_schema: serde_json::to_value(schema).unwrap_or(json!({})),
        }
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: ApproachFindInput = input.parse().map_err(|_| ToolError::ExecutionFailed)?;
        if cancel.is_cancelled() {
            return Err(ToolError::Timeout);
        }
        let index = approach_index(&self.catalog.current(), ApproachSettings::default());
        let matches: Vec<_> = rank(&index.guides, &input.situation, MAX_MATCHES)
            .into_iter()
            .map(|guide| {
                json!({
                    "id": guide.id,
                    "title": guide.title,
                    "use_when": guide.use_when,
                })
            })
            .collect();
        let mut output = json!({ "matches": matches });
        if matches.is_empty() {
            output["note"] = json!(format!(
                "no guide matched; {} guides exist. Describe the problem in other words, or go on without one.",
                index.guides.len()
            ));
        }
        Ok(ToolResult {
            call_id: APPROACH_FIND.to_string(),
            output,
            is_error: false,
            hints: Vec::new(),
        })
    }
}
