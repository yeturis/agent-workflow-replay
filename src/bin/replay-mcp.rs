#[path = "../../examples/support/mod.rs"]
#[allow(dead_code)]
mod support;

use std::{
    error::Error,
    sync::{Arc, Mutex},
};

use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use support::{Shipping, cases};
use verified_workflow_replay::{
    Contracts, Runtime, ToolCall, ToolContract, WriteFailure, mcp::Boundary,
};

#[derive(Deserialize, JsonSchema)]
struct Request {
    call: Option<ToolCall>,
    expected: Option<ToolContract>,
    required: Option<Contracts>,
}

#[derive(Clone)]
struct Server {
    shipping: Arc<Mutex<Shipping>>,
    drift_at_write: bool,
    lose_result: bool,
    router: ToolRouter<Self>,
}

#[tool_router]
impl Server {
    fn new(drift_at_write: bool, lose_result: bool) -> Self {
        Self {
            shipping: Arc::new(Mutex::new(Shipping::new(&cases().contracts))),
            drift_at_write,
            lose_result,
            router: Self::tool_router(),
        }
    }

    #[tool(description = "Return the active tool contracts.")]
    async fn contracts(&self) -> Result<CallToolResult, ErrorData> {
        let state = self
            .shipping
            .lock()
            .map_err(|_| ErrorData::internal_error("state lock poisoned", None))?;
        let contracts = state.contracts.clone();
        structured(contracts)
    }

    #[tool(description = "Check a read contract and dispatch under the same guard.")]
    async fn guarded_read(
        &self,
        Parameters(request): Parameters<Request>,
    ) -> Result<CallToolResult, ErrorData> {
        let call = request
            .call
            .ok_or_else(|| ErrorData::invalid_params("call required", None))?;
        let expected = request
            .expected
            .ok_or_else(|| ErrorData::invalid_params("expected required", None))?;
        let mut state = self
            .shipping
            .lock()
            .map_err(|_| ErrorData::internal_error("state lock poisoned", None))?;
        let result = match state.read(&call, &expected) {
            Ok(value) => Boundary::Ok { value },
            Err(verified_workflow_replay::HandoffReason::ContractDrift(tool)) => {
                Boundary::Drift { tool }
            }
            Err(reason) => Boundary::Rejected {
                reason: format!("{reason:?}"),
            },
        };
        if self.drift_at_write && call.tool == "quote_shipping" {
            state.contracts.get_mut("record_quote").unwrap().version = "2".into();
        }
        structured(result)
    }

    #[tool(description = "Check all pins and dispatch one write atomically.")]
    async fn guarded_write(
        &self,
        Parameters(request): Parameters<Request>,
    ) -> Result<CallToolResult, ErrorData> {
        let call = request
            .call
            .ok_or_else(|| ErrorData::invalid_params("call required", None))?;
        let required = request
            .required
            .ok_or_else(|| ErrorData::invalid_params("required required", None))?;
        let mut state = self
            .shipping
            .lock()
            .map_err(|_| ErrorData::internal_error("state lock poisoned", None))?;
        state.lose_write_result = self.lose_result;
        let result = match state.guarded_write(&call, &required) {
            Ok(value) => Boundary::Ok { value },
            Err(WriteFailure::ContractDrift(tool)) => Boundary::Drift { tool },
            Err(WriteFailure::Rejected(reason)) => Boundary::Rejected { reason },
            Err(WriteFailure::Uncertain(reason)) => {
                return Err(ErrorData::internal_error(reason, None));
            }
        };
        structured(result)
    }
}

fn structured(value: impl serde::Serialize) -> Result<CallToolResult, ErrorData> {
    serde_json::to_value(value)
        .map(CallToolResult::structured)
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))
}

#[tool_handler(router = self.router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    Server::new(
        args.iter().any(|arg| arg == "--drift-at-write"),
        args.iter().any(|arg| arg == "--lose-result"),
    )
    .serve(rmcp::transport::stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}
