mod support;

use std::time::Instant;

use support::{Shipping, cases};
use verified_workflow_replay::{HandoffReason, ReplayOutcome, ScalarKind, compile};

fn main() -> Result<(), String> {
    let suite = cases();
    let admission_started = Instant::now();
    let plan = compile(&suite.training, &suite.contracts)
        .and_then(|candidate| candidate.verify(&suite.held_out))
        .map_err(|error| format!("The recorded workflow could not be verified: {error}"))?;
    let admission_elapsed = admission_started.elapsed();

    let started = Instant::now();
    let mut matched = 0;
    for trace in &suite.evaluation {
        let mut runtime = Shipping::new(&suite.contracts);
        let (expected, reads) = trace.steps.split_last().ok_or("missing expected write")?;
        let outcome = plan.replay(&trace.input, &mut runtime);
        if outcome != ReplayOutcome::Replayed(expected.result.clone())
            || runtime.writes.as_slice() != std::slice::from_ref(&expected.call)
            || !runtime.reads.iter().eq(reads.iter().map(|step| &step.call))
        {
            return Err(format!("Outcome differed from the reference: {outcome:?}"));
        }
        matched += 1;
    }
    let first = suite.evaluation.first().ok_or("missing evaluation cases")?;

    let mut drifted = Shipping::new(&suite.contracts);
    drifted
        .contracts
        .get_mut("record_quote")
        .ok_or("missing write contract")?
        .arguments
        .insert("fee".into(), ScalarKind::Text);
    let drift_outcome = plan.replay(&first.input, &mut drifted);
    if drift_outcome != ReplayOutcome::Handoff(HandoffReason::ContractDrift("record_quote".into()))
        || !drifted.reads.is_empty()
        || !drifted.writes.is_empty()
    {
        return Err(format!("Drift case did not stop safely: {drift_outcome:?}"));
    }

    let mut drifted = Shipping::new(&suite.contracts);
    drifted.drift_at_commit = Some("quote_shipping");
    let drift_outcome = plan.replay(&first.input, &mut drifted);
    if drift_outcome
        != ReplayOutcome::Handoff(HandoffReason::ContractDrift("quote_shipping".into()))
        || drifted.reads.len() != 2
        || !drifted.writes.is_empty()
    {
        return Err(format!("Late drift did not stop safely: {drift_outcome:?}"));
    }
    let per_success = started.elapsed() / matched;

    println!("Admitted on {} held-out traces", suite.held_out.len());
    for trace in &suite.evaluation {
        println!(
            "{:?}: replay matched the reference calls and receipt",
            trace.input["order_id"]
        );
    }
    println!("Changed write schema: handoff before any write");
    println!("Read contract changed at write boundary: handoff before any write");
    println!(
        "Replay coverage: {matched}/{} offered scenarios",
        suite.evaluation.len() + 2
    );
    println!("Outcome parity: {matched}/{matched} completed replays");
    println!(
        "Planner calls: 0; billable API cost per successful replay: $0 (local fixture, no network)"
    );
    println!(
        "Local wall time per successful replay: {per_success:?} (all attempts); one-time admission: {admission_elapsed:?}"
    );
    Ok(())
}
