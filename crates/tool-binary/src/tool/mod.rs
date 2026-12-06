//! The `binary` tool: static analysis of one executable at a time. It only
//! reads (the binary never runs), so a host can hand it to subagents.

mod input;
mod ops;

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use rusty_tool_api::{
    CancellationToken, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput, ToolResult,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::load::Loader;
pub use input::{BinaryInput, Op};

pub const BINARY_TOOL: &str = "binary";

pub struct BinaryTool {
    workspace: PathBuf,
    loader: Loader,
    /// The last path asked for, used when a call leaves `path` out.
    last: Mutex<Option<String>>,
}

impl BinaryTool {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            loader: Loader::default(),
            last: Mutex::new(None),
        }
    }
}

#[async_trait]
impl ToolExecutor for BinaryTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            id: ToolId::new(BINARY_TOOL),
            name: BINARY_TOOL.to_string(),
            description: "Read an executable without running it: Mach-O (universal binaries and .app \
                 bundles too), ELF and PE. Start with op info (format, libraries, protections, likely \
                 language). imports, exports, symbols and strings list what it uses and contains, with \
                 addresses. xrefs finds the instructions that use a string, import or address; \
                 disassemble shows a function's instructions with the names and strings they reach; \
                 decompile gives C-like pseudocode (Ghidra). signature shows macOS signing and \
                 entitlements. Cite findings as binary@0xADDRESS."
                .to_string(),
            input_schema: serde_json::to_value(schemars::schema_for!(BinaryInput)).unwrap_or(json!({})),
        }
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        let decompiling = arguments["op"].as_str() == Some("decompile");
        let longest = if decompiling {
            crate::decompile::FIRST_CALL
        } else {
            Duration::from_secs(240)
        };
        Some(default.max(longest + Duration::from_secs(60)))
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: BinaryInput = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(refused(format!("Invalid arguments: {e}"))),
        };
        let path = {
            let mut last = self.last.lock().await;
            match input
                .path
                .clone()
                .filter(|p| !p.trim().is_empty())
                .or_else(|| last.clone())
            {
                Some(path) => {
                    *last = Some(path.clone());
                    path
                }
                None => return Ok(refused("needs path: the binary to read".into())),
            }
        };
        let loaded = match self
            .loader
            .load(&self.workspace, &path, input.arch.as_deref())
            .await
        {
            Ok(loaded) => loaded,
            Err(reason) => return Ok(refused(reason)),
        };
        match ops::run(&loaded, &input, &cancel).await {
            Ok(output) => Ok(ToolResult {
                call_id: BINARY_TOOL.to_string(),
                output,
                is_error: false,
                hints: Vec::new(),
            }),
            Err(reason) => Ok(refused(reason)),
        }
    }
}

fn refused(reason: String) -> ToolResult {
    ToolResult {
        call_id: BINARY_TOOL.to_string(),
        output: json!({ "status": "refused", "reason": reason }),
        is_error: true,
        hints: Vec::new(),
    }
}
