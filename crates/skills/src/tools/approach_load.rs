//! `approach.load`: one approach guide's full text, by id.

use async_trait::async_trait;
use rusty_protocol::approaches::ApproachSettings;
use rusty_protocol::tools::ToolHint;
use rusty_tool_api::{
    CancellationToken, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput, ToolResult,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::ranking::closest_ids;
use crate::{approach_index, CatalogHandle};

pub const APPROACH_LOAD: &str = "approach.load";

/// Input for the `approach.load` tool.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ApproachLoadInput {
    /// The guide's id, as listed under "Approach guides" or returned by
    /// `approach.find`.
    pub id: String,
}

/// Returns an in-scope guide's title, version and text, with an
/// `ApproachDelivered` hint so the run counts it as delivered. An unknown id
/// is a status with the closest ids, not an error.
pub struct ApproachLoadTool {
    catalog: CatalogHandle,
}

impl ApproachLoadTool {
    pub fn new(catalog: impl Into<CatalogHandle>) -> Self {
        Self {
            catalog: catalog.into(),
        }
    }
}

#[async_trait]
impl ToolExecutor for ApproachLoadTool {
    fn descriptor(&self) -> ToolDescriptor {
        let schema = schemars::schema_for!(ApproachLoadInput);
        ToolDescriptor {
            id: ToolId::new(APPROACH_LOAD),
            name: "Load approach guide".to_string(),
            description: "Read an approach guide: how to approach one kind of problem (debugging, \
                 an architecture decision, splitting a long function, ...). Call it with an id \
                 from the \"Approach guides\" list when your situation matches, before you go on."
                .to_string(),
            input_schema: serde_json::to_value(schema).unwrap_or(json!({})),
        }
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: ApproachLoadInput = input.parse().map_err(|_| ToolError::ExecutionFailed)?;
        if cancel.is_cancelled() {
            return Err(ToolError::Timeout);
        }
        // Settings do not matter for a lookup; the index is only the list
        // of in-scope guides here.
        let index = approach_index(&self.catalog.current(), ApproachSettings::default());
        let wanted = input.id.trim();
        let Some(guide) = index.get(wanted) else {
            let closest = closest_ids(
                index.guides.iter().map(|guide| guide.id.as_str()),
                wanted,
                3,
            );
            return Ok(result(json!({
                "status": "not_found",
                "id": wanted,
                "closest": closest,
            })));
        };
        let mut loaded = result(json!({
            "id": guide.id,
            "title": guide.title,
            "version": guide.version,
            "text": guide.body,
        }));
        loaded.hints.push(ToolHint::ApproachDelivered {
            id: guide.id.clone(),
            version: guide.version,
            condensed: false,
        });
        Ok(loaded)
    }
}

fn result(output: serde_json::Value) -> ToolResult {
    ToolResult {
        call_id: APPROACH_LOAD.to_string(),
        output,
        is_error: false,
        hints: Vec::new(),
    }
}
