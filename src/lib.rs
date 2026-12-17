//! Compile a fixed sequence of side-effect-free reads and one guarded write from recorded traces.
//! The caller selects and authorizes the task; a trusted [`Runtime`] enforces tool contracts.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
pub mod mcp;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Scalar {
    Text(String),
    Integer(i64),
    Boolean(bool),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScalarKind {
    Text,
    Integer,
    Boolean,
}

impl Scalar {
    fn kind(&self) -> ScalarKind {
        match self {
            Self::Text(_) => ScalarKind::Text,
            Self::Integer(_) => ScalarKind::Integer,
            Self::Boolean(_) => ScalarKind::Boolean,
        }
    }
}

pub type Fields = BTreeMap<String, Scalar>;
pub type Schema = BTreeMap<String, ScalarKind>;
pub type Contracts = BTreeMap<String, ToolContract>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Write,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolContract {
    pub version: String,
    pub effect: Effect,
    pub arguments: Schema,
    pub result: Schema,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub tool: String,
    pub arguments: Fields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub call: ToolCall,
    pub result: Fields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub input: Fields,
    pub steps: Vec<Observation>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompileError {
    NeedDistinctTrainingInputs,
    InvalidToolSequence,
    ContractMissing(String),
    TraceShapeMismatch,
    UnprovenBinding { step: usize, argument: String },
    NeedHeldOutInputs,
    HeldOutMismatch { case: usize, step: usize },
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedDistinctTrainingInputs => {
                write!(f, "provide at least two distinct training inputs")
            }
            Self::InvalidToolSequence => write!(
                f,
                "expected versioned reads followed by one versioned write"
            ),
            Self::ContractMissing(tool) => write!(f, "no contract for tool {tool}"),
            Self::TraceShapeMismatch => write!(
                f,
                "trace does not match the input schema, tool sequence, or contract"
            ),
            Self::UnprovenBinding { step, argument } => {
                write!(
                    f,
                    "step {step} argument {argument} has no unique, varying source"
                )
            }
            Self::NeedHeldOutInputs => {
                write!(f, "provide distinct held-out inputs not used in training")
            }
            Self::HeldOutMismatch { case, step } => {
                write!(f, "held-out case {case} diverged at step {step}")
            }
        }
    }
}

impl std::error::Error for CompileError {}

#[derive(Clone)]
enum Binding {
    Input(String),
    Output(usize, String),
}

impl Binding {
    fn value<'a>(
        &self,
        input: &'a Fields,
        outputs: &'a [impl Borrow<Fields>],
    ) -> Option<&'a Scalar> {
        match self {
            Self::Input(name) => input.get(name),
            Self::Output(index, name) => outputs.get(*index)?.borrow().get(name),
        }
    }
}

struct Instruction {
    tool: String,
    args: BTreeMap<String, Binding>,
}

impl Instruction {
    fn call(&self, input: &Fields, outputs: &[impl Borrow<Fields>]) -> Option<ToolCall> {
        let arguments = self
            .args
            .iter()
            .map(|(name, binding)| {
                binding
                    .value(input, outputs)
                    .map(|value| (name.clone(), value.clone()))
            })
            .collect::<Option<_>>()?;
        Some(ToolCall {
            tool: self.tool.clone(),
            arguments,
        })
    }
}

struct Plan {
    instructions: Vec<Instruction>,
    input_schema: Schema,
    required: Contracts,
}

/// A compiled plan that cannot run until it passes [`Candidate::verify`].
pub struct Candidate {
    plan: Plan,
    training_inputs: Vec<Fields>,
}

/// A plan admitted by held-out verification. There is no unchecked constructor.
pub struct VerifiedWorkflow(Plan);

/// Infer each argument from exactly one varying input or earlier result field.
/// The traces and contracts must come from a trusted source.
pub fn compile(training: &[Trace], contracts: &Contracts) -> Result<Candidate, CompileError> {
    let inputs: Vec<_> = training.iter().map(|trace| trace.input.clone()).collect();
    if inputs.len() < 2 || !distinct(&inputs) {
        return Err(CompileError::NeedDistinctTrainingInputs);
    }
    let first = &training[0];
    let input_schema = first
        .input
        .iter()
        .map(|(key, value)| (key.clone(), value.kind()))
        .collect();
    let mut required = BTreeMap::new();
    if first.steps.len() < 2 {
        return Err(CompileError::InvalidToolSequence);
    }
    for (index, observation) in first.steps.iter().enumerate() {
        let name = &observation.call.tool;
        let contract = contracts
            .get(name)
            .ok_or_else(|| CompileError::ContractMissing(name.clone()))?;
        let expected = if index + 1 == first.steps.len() {
            Effect::Write
        } else {
            Effect::Read
        };
        if contract.effect != expected || contract.version.is_empty() {
            return Err(CompileError::InvalidToolSequence);
        }
        required.insert(name.clone(), contract.clone());
    }

    let mut plan = Plan {
        instructions: Vec::new(),
        input_schema,
        required,
    };
    for trace in training {
        if !matches_schema(&trace.input, &plan.input_schema)
            || trace.steps.len() != first.steps.len()
            || !trace
                .steps
                .iter()
                .zip(&first.steps)
                .all(|(step, reference)| {
                    step.call.tool == reference.call.tool && plan.observation_matches(step)
                })
        {
            return Err(CompileError::TraceShapeMismatch);
        }
    }

    let mut available: Vec<_> = plan
        .input_schema
        .keys()
        .cloned()
        .map(Binding::Input)
        .collect();
    let mut previous = vec![Vec::<&Fields>::new(); training.len()];
    for (index, observation) in first.steps.iter().enumerate() {
        let mut args = BTreeMap::new();
        for key in observation.call.arguments.keys() {
            let observed = &observation.call.arguments[key];
            // Constant or ambiguous values do not prove data provenance.
            if training
                .iter()
                .all(|trace| &trace.steps[index].call.arguments[key] == observed)
            {
                return Err(CompileError::UnprovenBinding {
                    step: index,
                    argument: key.clone(),
                });
            }
            let matches: Vec<_> = available
                .iter()
                .filter(|binding| {
                    training.iter().zip(&previous).all(|(trace, outputs)| {
                        binding.value(&trace.input, outputs)
                            == trace.steps[index].call.arguments.get(key)
                    })
                })
                .collect();
            let [source] = matches.as_slice() else {
                return Err(CompileError::UnprovenBinding {
                    step: index,
                    argument: key.clone(),
                });
            };
            args.insert(key.clone(), (*source).clone());
        }
        plan.instructions.push(Instruction {
            tool: observation.call.tool.clone(),
            args,
        });
        available.extend(
            observation
                .result
                .keys()
                .cloned()
                .map(|key| Binding::Output(index, key)),
        );
        for (outputs, trace) in previous.iter_mut().zip(training) {
            outputs.push(&trace.steps[index].result);
        }
    }
    Ok(Candidate {
        plan,
        training_inputs: inputs,
    })
}

impl Candidate {
    /// Compare the predicted calls, including the final write, to separate recorded examples.
    /// Recorded read results are used as inputs; verification does not call tools.
    pub fn verify(self, held_out: &[Trace]) -> Result<VerifiedWorkflow, CompileError> {
        let inputs: Vec<_> = held_out.iter().map(|trace| trace.input.clone()).collect();
        if inputs.is_empty()
            || !distinct(&inputs)
            || inputs
                .iter()
                .any(|input| self.training_inputs.contains(input))
        {
            return Err(CompileError::NeedHeldOutInputs);
        }
        for (case, trace) in held_out.iter().enumerate() {
            if !matches_schema(&trace.input, &self.plan.input_schema)
                || trace.steps.len() != self.plan.instructions.len()
            {
                return Err(CompileError::TraceShapeMismatch);
            }
            let mut outputs = Vec::new();
            for (step, (expected, observed)) in
                self.plan.instructions.iter().zip(&trace.steps).enumerate()
            {
                if expected.call(&trace.input, &outputs).as_ref() != Some(&observed.call)
                    || !self.plan.observation_matches(observed)
                {
                    return Err(CompileError::HeldOutMismatch { case, step });
                }
                outputs.push(&observed.result);
            }
        }
        Ok(VerifiedWorkflow(self.plan))
    }
}

impl Plan {
    fn observation_matches(&self, step: &Observation) -> bool {
        self.required.get(&step.call.tool).is_some_and(|contract| {
            matches_schema(&step.call.arguments, &contract.arguments)
                && matches_schema(&step.result, &contract.result)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandoffReason {
    InputSchemaMismatch,
    ContractDrift(String),
    CatalogueUnavailable(String),
    ReadFailed(String),
    ReadSchemaMismatch(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    Replayed(Fields),
    /// No write was attempted. The host can decide how to continue.
    Handoff(HandoffReason),
    /// The backend denied the write. Do not retry through a different path.
    WriteRejected(String),
    /// Reconcile the outcome before attempting another write.
    WriteOutcomeUnknown(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum WriteFailure {
    /// The backend guarantees no write was attempted.
    ContractDrift(String),
    /// The backend refused the write without dispatching it.
    Rejected(String),
    /// The write may have happened. Do not retry or automatically fall back.
    Uncertain(String),
}

/// Backend bound to the intended service and principal for this replay.
///
/// The backend, not the SDK, must guarantee effect classification, version identity,
/// authorization, and atomic check-and-dispatch. Transport errors after attempting a write
/// must map to [`WriteFailure::Uncertain`] unless non-dispatch is guaranteed.
pub trait Runtime {
    fn contracts(&mut self) -> Result<Contracts, String>;

    /// Dispatch a side-effect-free read only if the expected contract is still active.
    fn read(&mut self, call: &ToolCall, expected: &ToolContract) -> Result<Fields, HandoffReason>;

    /// Compare all required contracts, enforce authorization, and dispatch under the same guard.
    /// Do not implement this with an independent, racy list-then-call.
    fn guarded_write(
        &mut self,
        call: &ToolCall,
        required: &Contracts,
    ) -> Result<Fields, WriteFailure>;
}

impl VerifiedWorkflow {
    /// Replay one authorized input. This method never calls a planner, falls back, or retries.
    pub fn replay(&self, input: &Fields, runtime: &mut impl Runtime) -> ReplayOutcome {
        use ReplayOutcome::{Handoff, Replayed, WriteOutcomeUnknown, WriteRejected};

        if !matches_schema(input, &self.0.input_schema) {
            return Handoff(HandoffReason::InputSchemaMismatch);
        }
        let actual = match runtime.contracts() {
            Ok(actual) => actual,
            Err(error) => return Handoff(HandoffReason::CatalogueUnavailable(error)),
        };
        if let Some(tool) = changed_contract(&self.0.required, &actual) {
            return Handoff(HandoffReason::ContractDrift(tool));
        }

        let (write, reads) = self
            .0
            .instructions
            .split_last()
            .expect("verified plan has a write");
        let mut outputs = Vec::new();
        for step in reads {
            let contract = &self.0.required[&step.tool];
            let call = step
                .call(input, &outputs)
                .expect("input and prior read shapes were checked");
            let result = match runtime.read(&call, contract) {
                Ok(result) => result,
                Err(reason) => return Handoff(reason),
            };
            if !matches_schema(&result, &contract.result) {
                return Handoff(HandoffReason::ReadSchemaMismatch(step.tool.clone()));
            }
            outputs.push(result);
        }

        let call = write
            .call(input, &outputs)
            .expect("input and prior read shapes were checked");
        match runtime.guarded_write(&call, &self.0.required) {
            Ok(result) if matches_schema(&result, &self.0.required[&write.tool].result) => {
                Replayed(result)
            }
            Ok(_) => WriteOutcomeUnknown("write response did not match its contract".into()),
            Err(WriteFailure::ContractDrift(tool)) => Handoff(HandoffReason::ContractDrift(tool)),
            Err(WriteFailure::Rejected(reason)) => WriteRejected(reason),
            Err(WriteFailure::Uncertain(reason)) => WriteOutcomeUnknown(reason),
        }
    }
}

/// Find the first missing or changed pinned contract, ignoring unrelated tools.
pub fn changed_contract(required: &Contracts, actual: &Contracts) -> Option<String> {
    required
        .iter()
        .find(|(name, expected)| actual.get(*name) != Some(*expected))
        .map(|(name, _)| name.clone())
}

fn matches_schema(fields: &Fields, schema: &Schema) -> bool {
    fields.len() == schema.len()
        && schema
            .iter()
            .all(|(key, kind)| fields.get(key).is_some_and(|value| value.kind() == *kind))
}

fn distinct(inputs: &[Fields]) -> bool {
    inputs
        .iter()
        .enumerate()
        .all(|(index, input)| !inputs[..index].contains(input))
}
