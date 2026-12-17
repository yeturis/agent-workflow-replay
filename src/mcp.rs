use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Contracts, Fields, HandoffReason, Runtime, ToolCall, ToolContract, WriteFailure};

pub struct McpRuntime {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpRuntime {
    pub fn spawn(command: &mut Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take().ok_or("MCP stdin unavailable")?;
        let output = child.stdout.take().ok_or("MCP stdout unavailable")?;
        let mut runtime = Self {
            child,
            input,
            output: BufReader::new(output),
            next_id: 0,
        };
        let _: Value = runtime.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"verified-workflow-replay","version":"0.1.0"}
            }),
        )?;
        runtime.notify("notifications/initialized", json!({}))?;
        Ok(runtime)
    }

    fn send(&mut self, value: Value) -> Result<(), String> {
        let line = serde_json::to_string(&value).map_err(|e| e.to_string())?;
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|e| e.to_string())
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    fn request<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        loop {
            let mut line = String::new();
            if self
                .output
                .read_line(&mut line)
                .map_err(|e| e.to_string())?
                == 0
            {
                return Err("MCP process closed stdout".into());
            }
            let value: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if value.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(error.to_string());
            }
            return serde_json::from_value(
                value
                    .get("result")
                    .cloned()
                    .ok_or("MCP response missing result")?,
            )
            .map_err(|e| e.to_string());
        }
    }

    fn call<T: DeserializeOwned>(
        &mut self,
        tool: &str,
        arguments: impl Serialize,
    ) -> Result<T, String> {
        let value: Value =
            self.request("tools/call", json!({"name":tool,"arguments":arguments}))?;
        if value.get("isError") == Some(&Value::Bool(true)) {
            return Err(value.to_string());
        }
        serde_json::from_value(
            value
                .get("structuredContent")
                .cloned()
                .ok_or("MCP result missing structuredContent")?,
        )
        .map_err(|e| e.to_string())
    }

    pub fn tool_names(&mut self) -> Result<Vec<String>, String> {
        let value: Value = self.request("tools/list", json!({}))?;
        let tools = value
            .get("tools")
            .and_then(Value::as_array)
            .ok_or("MCP tools/list missing tools")?;
        tools
            .iter()
            .map(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| "MCP tool missing name".into())
            })
            .collect()
    }
}

impl Drop for McpRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Runtime for McpRuntime {
    fn contracts(&mut self) -> Result<Contracts, String> {
        self.call("contracts", json!({}))
    }

    fn read(&mut self, call: &ToolCall, expected: &ToolContract) -> Result<Fields, HandoffReason> {
        let response: Boundary = self
            .call("guarded_read", json!({"call":call,"expected":expected}))
            .map_err(HandoffReason::ReadFailed)?;
        match response {
            Boundary::Ok { value } => Ok(value),
            Boundary::Drift { tool } => Err(HandoffReason::ContractDrift(tool)),
            Boundary::Rejected { reason } => Err(HandoffReason::ReadFailed(reason)),
        }
    }

    fn guarded_write(
        &mut self,
        call: &ToolCall,
        required: &Contracts,
    ) -> Result<Fields, WriteFailure> {
        let response: Boundary = self
            .call("guarded_write", json!({"call":call,"required":required}))
            .map_err(WriteFailure::Uncertain)?;
        match response {
            Boundary::Ok { value } => Ok(value),
            Boundary::Drift { tool } => Err(WriteFailure::ContractDrift(tool)),
            Boundary::Rejected { reason } => Err(WriteFailure::Rejected(reason)),
        }
    }
}

#[derive(serde::Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Boundary {
    Ok { value: Fields },
    Drift { tool: String },
    Rejected { reason: String },
}
