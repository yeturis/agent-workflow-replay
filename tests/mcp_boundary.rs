#[path = "../examples/support/mod.rs"]
#[allow(dead_code)]
mod support;

use std::process::Command;

use support::cases;
use verified_workflow_replay::{HandoffReason, ReplayOutcome, compile, mcp::McpRuntime};

fn runtime(flag: Option<&str>) -> McpRuntime {
    let mut command = Command::new(env!("CARGO_BIN_EXE_replay-mcp"));
    if let Some(flag) = flag {
        command.arg(flag);
    }
    McpRuntime::spawn(&mut command).unwrap()
}

#[test]
fn real_mcp_process_replays_with_contract_guard() {
    let suite = cases();
    let plan = compile(&suite.training, &suite.contracts)
        .unwrap()
        .verify(&suite.held_out)
        .unwrap();
    let mut runtime = runtime(None);
    assert_eq!(
        runtime.tool_names().unwrap(),
        ["contracts", "guarded_read", "guarded_write"]
    );
    let trace = &suite.evaluation[0];
    assert_eq!(
        plan.replay(&trace.input, &mut runtime),
        ReplayOutcome::Replayed(trace.steps[2].result.clone())
    );
}

#[test]
fn real_mcp_process_rejects_drift_after_reads_before_write() {
    let suite = cases();
    let plan = compile(&suite.training, &suite.contracts)
        .unwrap()
        .verify(&suite.held_out)
        .unwrap();
    let mut runtime = runtime(Some("--drift-at-write"));
    assert_eq!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::ContractDrift("record_quote".into()))
    );
}

#[test]
fn real_mcp_process_lost_write_response_is_terminal() {
    let suite = cases();
    let plan = compile(&suite.training, &suite.contracts)
        .unwrap()
        .verify(&suite.held_out)
        .unwrap();
    let mut runtime = runtime(Some("--lose-result"));
    assert!(matches!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::WriteOutcomeUnknown(_)
    ));
}
