#[path = "../examples/support/mod.rs"]
mod support;

use support::{Cases, Shipping, cases};
use verified_workflow_replay::{
    CompileError, Effect, Fields, HandoffReason, ReplayOutcome, Scalar, ScalarKind,
    VerifiedWorkflow, compile,
};

fn verified(suite: &Cases) -> VerifiedWorkflow {
    compile(&suite.training, &suite.contracts)
        .and_then(|candidate| candidate.verify(&suite.held_out))
        .expect("fixture should be admitted")
}

#[test]
fn repeats_reference_calls_and_outcome_on_new_inputs() {
    let suite = cases();
    let plan = verified(&suite);
    for trace in &suite.evaluation {
        assert!(
            suite
                .training
                .iter()
                .chain(&suite.held_out)
                .all(|prior| prior.input != trace.input),
            "evaluation leaked into plan admission"
        );
        let mut runtime = Shipping::new(&suite.contracts);
        let unrelated = runtime.contracts["record_quote"].clone();
        runtime
            .contracts
            .insert("unrelated_write".into(), unrelated);
        let (expected, reads) = trace.steps.split_last().unwrap();

        assert_eq!(
            plan.replay(&trace.input, &mut runtime),
            ReplayOutcome::Replayed(expected.result.clone())
        );
        assert!(runtime.reads.iter().eq(reads.iter().map(|step| &step.call)));
        assert_eq!(
            runtime.writes.as_slice(),
            std::slice::from_ref(&expected.call)
        );
    }
}

#[test]
fn rejects_ambiguous_provenance() {
    let mut suite = cases();
    for trace in &mut suite.training {
        let alias = trace.input["order_id"].clone();
        trace.input.insert("alias".into(), alias);
    }
    assert_eq!(
        compile(&suite.training, &suite.contracts).err(),
        Some(CompileError::UnprovenBinding {
            step: 0,
            argument: "order_id".into()
        })
    );
}

#[test]
fn rejects_constants_and_unlearned_transforms() {
    for fees in [[1, 1], [1, 2]] {
        let mut suite = cases();
        for (trace, fee) in suite.training.iter_mut().zip(fees) {
            trace.steps[2]
                .call
                .arguments
                .insert("fee".into(), Scalar::Integer(fee));
        }
        assert_eq!(
            compile(&suite.training, &suite.contracts).err(),
            Some(CompileError::UnprovenBinding {
                step: 2,
                argument: "fee".into()
            })
        );
    }
}

#[test]
fn rejects_a_write_before_the_last_step() {
    let mut suite = cases();
    suite.contracts.get_mut("get_order").unwrap().effect = Effect::Write;
    assert_eq!(
        compile(&suite.training, &suite.contracts).err(),
        Some(CompileError::InvalidToolSequence)
    );
}

#[test]
fn rejects_training_inputs_reused_for_verification() {
    let suite = cases();
    let candidate = compile(&suite.training, &suite.contracts).unwrap();
    assert_eq!(
        candidate.verify(&suite.training[..1]).err(),
        Some(CompileError::NeedHeldOutInputs)
    );
}

#[test]
fn rejects_a_held_out_write_that_differs_even_if_its_schema_matches() {
    let mut suite = cases();
    suite.held_out[1].steps[2]
        .call
        .arguments
        .insert("fee".into(), Scalar::Integer(1));
    let candidate = compile(&suite.training, &suite.contracts).unwrap();
    assert_eq!(
        candidate.verify(&suite.held_out).err(),
        Some(CompileError::HeldOutMismatch { case: 1, step: 2 })
    );
}

#[test]
fn changed_write_schema_or_missing_read_stops_before_dispatch() {
    let suite = cases();
    let plan = verified(&suite);
    let input = &suite.evaluation[0].input;
    let mut runtime = Shipping::new(&suite.contracts);
    runtime
        .contracts
        .get_mut("record_quote")
        .unwrap()
        .arguments
        .insert("fee".into(), ScalarKind::Text);
    assert_eq!(
        plan.replay(input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::ContractDrift("record_quote".into()))
    );
    assert!(runtime.reads.is_empty() && runtime.writes.is_empty());

    let mut runtime = Shipping::new(&suite.contracts);
    runtime.contracts.remove("get_order");
    assert_eq!(
        plan.replay(input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::ContractDrift("get_order".into()))
    );
    assert!(runtime.reads.is_empty() && runtime.writes.is_empty());
}

#[test]
fn detects_drift_at_read_dispatch_after_preflight() {
    let suite = cases();
    let plan = verified(&suite);
    let mut runtime = Shipping::new(&suite.contracts);
    runtime.drift_at_read = Some("quote_shipping");
    assert_eq!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::ContractDrift("quote_shipping".into()))
    );
    assert_eq!(runtime.reads.len(), 1);
    assert!(runtime.writes.is_empty());
}

#[test]
fn rechecks_write_and_upstream_contracts_at_write_dispatch() {
    let suite = cases();
    let plan = verified(&suite);
    for tool in ["get_order", "record_quote"] {
        let mut runtime = Shipping::new(&suite.contracts);
        runtime.drift_at_commit = Some(tool);
        assert_eq!(
            plan.replay(&suite.evaluation[0].input, &mut runtime),
            ReplayOutcome::Handoff(HandoffReason::ContractDrift(tool.into()))
        );
        assert_eq!(runtime.reads.len(), 2);
        assert!(runtime.writes.is_empty());
    }
}

#[test]
fn invalid_input_catalogue_error_and_malformed_read_never_write() {
    let suite = cases();
    let plan = verified(&suite);
    let mut runtime = Shipping::new(&suite.contracts);
    runtime.catalogue_down = true;
    assert_eq!(
        plan.replay(&Fields::new(), &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::InputSchemaMismatch)
    );
    assert_eq!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::CatalogueUnavailable(
            "fixture catalogue unavailable".into()
        ))
    );
    assert!(runtime.reads.is_empty() && runtime.writes.is_empty());

    runtime.catalogue_down = false;
    runtime.bad_read = true;
    assert_eq!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::Handoff(HandoffReason::ReadSchemaMismatch("get_order".into()))
    );
    assert_eq!(runtime.reads.len(), 1);
    assert!(runtime.writes.is_empty());
}

#[test]
fn a_denial_is_terminal_without_dispatch() {
    let suite = cases();
    let plan = verified(&suite);
    let mut runtime = Shipping::new(&suite.contracts);
    runtime.deny_write = true;
    assert_eq!(
        plan.replay(&suite.evaluation[0].input, &mut runtime),
        ReplayOutcome::WriteRejected("fixture authorization denied".into())
    );
    assert!(runtime.writes.is_empty());
}

#[test]
fn missing_or_malformed_write_response_is_terminal_without_retry() {
    let suite = cases();
    let plan = verified(&suite);
    for lost_response in [true, false] {
        let mut runtime = Shipping::new(&suite.contracts);
        runtime.lose_write_result = lost_response;
        runtime.bad_write_result = !lost_response;
        let outcome = plan.replay(&suite.evaluation[0].input, &mut runtime);
        assert!(matches!(outcome, ReplayOutcome::WriteOutcomeUnknown(_)));
        assert_eq!(runtime.writes.len(), 1);
    }
}
