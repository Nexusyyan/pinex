//! Official `rmcp` 3.17 stdio MCP server surface: a thin adapter over `PinexCore`.
#![cfg(feature = "mcp")]

use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde_json::json;

use crate::agent_core::{
    AppResult, ClearHistoryArgs, DebugBundleArgs, HistoryListArgs, OcrRecognizeArgs, PinexCore,
    Source, TailLogs, UpdateConfigArgs,
};

fn wrap(result: AppResult) -> Result<CallToolResult, McpError> {
    Ok(match result {
        Ok(data) => CallToolResult::structured(json!({ "ok": true, "data": data })),
        // Domain errors are returned as tool results (with `hint`) rather than protocol errors.
        Err(err) => CallToolResult::structured_error(err.to_json()),
    })
}

/// Pinex MCP server handler exposing diagnostic, query, OCR, and safe configuration tools.
#[derive(Clone)]
pub struct PinexMcp {
    core: Arc<PinexCore>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl PinexMcp {
    pub fn new(core: Arc<PinexCore>) -> Self {
        Self {
            core,
            tool_router: Self::tool_router(),
        }
    }

    /// Run fast read-only self-diagnostics covering profile writability, config validity,
    /// OS permissions, OCR readiness, and updater preflight, with actionable remediation hints.
    #[tool(annotations(read_only_hint = true))]
    async fn doctor(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.doctor())
    }

    /// Return a read-only redacted runtime and storage snapshot (version, config summary,
    /// tray/window state, OCR/model readiness, history count, updater status, and last error).
    #[tool(annotations(read_only_hint = true))]
    async fn status(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.status())
    }

    /// Return the most recent structured JSONL log lines from the active profile log directory.
    #[tool(annotations(read_only_hint = true))]
    async fn tail_logs(
        &self,
        Parameters(req): Parameters<TailLogs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.tail_logs(&req))
    }

    /// Create a redacted zip diagnostic bundle containing version info, doctor, status,
    /// redacted config, and daily JSONL logs. Set dry_run=true to preview without writing.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true
    ))]
    async fn create_debug_bundle(
        &self,
        Parameters(req): Parameters<DebugBundleArgs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.create_debug_bundle(&req, Source::Mcp))
    }

    /// Read the active sanitized Pinex configuration (`config.json`).
    #[tool(annotations(read_only_hint = true))]
    async fn get_config(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.get_config())
    }

    /// Update one or more Pinex configuration fields atomically.
    /// Set dry_run=true to validate and preview changes without modifying `config.json`.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true
    ))]
    async fn update_config(
        &self,
        Parameters(req): Parameters<UpdateConfigArgs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.update_config(&req, Source::Mcp))
    }

    /// List entries stored in the opt-in local screenshot history ring.
    #[tool(annotations(read_only_hint = true))]
    async fn list_history(
        &self,
        Parameters(req): Parameters<HistoryListArgs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.list_history(&req))
    }

    /// Destructively clear all archived screenshot history thumbnails and metadata.
    /// Requires confirm=true to delete; set dry_run=true to preview the count safely.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true
    ))]
    async fn clear_history(
        &self,
        Parameters(req): Parameters<ClearHistoryArgs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.clear_history(&req, Source::Mcp))
    }

    /// Check offline OS-native OCR and optional PP-OCRv5 ONNX model pack readiness.
    #[tool(annotations(read_only_hint = true))]
    async fn ocr_status(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.ocr_status())
    }

    /// Run offline OCR and optional QR code decoding on a local PNG, JPEG, or WebP image file.
    #[tool(annotations(read_only_hint = true))]
    async fn recognize_image(
        &self,
        Parameters(req): Parameters<OcrRecognizeArgs>,
    ) -> Result<CallToolResult, McpError> {
        wrap(self.core.recognize_image(&req))
    }

    /// Report active floating pin window telemetry for the active profile.
    #[tool(annotations(read_only_hint = true))]
    async fn list_pins(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.list_pins())
    }

    /// Return read-only in-app self-update channel metadata, preflight status, and last apply result.
    #[tool(annotations(read_only_hint = true))]
    async fn update_status(&self) -> Result<CallToolResult, McpError> {
        wrap(self.core.update_status())
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for PinexMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("pinex", env!("CARGO_PKG_VERSION")).with_title("Pinex"),
            )
            .with_instructions(
                "Pinex ultra-low-memory screenshot, pin, OCR, and recording desktop utility. \
                 Call doctor first when something fails. Mutating tools accept dry_run=true \
                 to preview without writing; destructive tools (clear_history) require \
                 confirm=true. Errors return {ok:false,error:{code,message,hint}}; follow hint.",
            )
    }
}

/// Serves the Pinex MCP server over stdio until the client closes stdin.
pub async fn serve(core: Arc<PinexCore>) -> anyhow::Result<()> {
    let service = PinexMcp::new(core).serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
