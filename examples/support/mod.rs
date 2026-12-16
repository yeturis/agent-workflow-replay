use serde::Deserialize;
use verified_workflow_replay::{
    Contracts, Effect, Fields, HandoffReason, Runtime, Scalar, ToolCall, ToolContract, Trace,
    WriteFailure, changed_contract,
};

#[derive(Deserialize)]
pub struct Cases {
    pub contracts: Contracts,
    pub training: Vec<Trace>,
    pub held_out: Vec<Trace>,
    pub evaluation: Vec<Trace>,
}

pub fn cases() -> Cases {
    serde_json::from_str(include_str!("../../fixtures/shipping.json")).expect("valid demo fixture")
}

#[derive(Default)]
pub struct Shipping {
    pub contracts: Contracts,
    pub reads: Vec<ToolCall>,
    pub writes: Vec<ToolCall>,
    pub catalogue_down: bool,
    pub bad_read: bool,
    pub drift_at_read: Option<&'static str>,
    pub drift_at_commit: Option<&'static str>,
    pub deny_write: bool,
    pub lose_write_result: bool,
    pub bad_write_result: bool,
}

impl Shipping {
    pub fn new(contracts: &Contracts) -> Self {
        Self {
            contracts: contracts.clone(),
            ..Self::default()
        }
    }
}

impl Runtime for Shipping {
    fn contracts(&mut self) -> Result<Contracts, String> {
        if self.catalogue_down {
            return Err("fixture catalogue unavailable".into());
        }
        Ok(self.contracts.clone())
    }

    fn read(&mut self, call: &ToolCall, expected: &ToolContract) -> Result<Fields, HandoffReason> {
        if self.drift_at_read == Some(call.tool.as_str()) {
            self.contracts
                .get_mut(&call.tool)
                .expect("fixture contract")
                .version = "2".into();
        }
        if self.contracts.get(&call.tool) != Some(expected) || expected.effect != Effect::Read {
            return Err(HandoffReason::ContractDrift(call.tool.clone()));
        }
        self.reads.push(call.clone());
        if self.bad_read {
            return Ok(Fields::new());
        }
        let failed = || HandoffReason::ReadFailed(call.tool.clone());
        let result = match call.tool.as_str() {
            "get_order" => {
                let Some(Scalar::Text(id)) = call.arguments.get("order_id") else {
                    return Err(failed());
                };
                let (grams, zone) = match id.as_str() {
                    "a1" => (1000, "us"),
                    "a2" => (2200, "ca"),
                    "b1" => (1450, "ca"),
                    "b2" => (3600, "us"),
                    "c1" => (2650, "us"),
                    "c2" => (725, "ca"),
                    _ => return Err(failed()),
                };
                Fields::from([
                    ("grams".into(), Scalar::Integer(grams)),
                    ("zone".into(), Scalar::Text(zone.into())),
                ])
            }
            "quote_shipping" => {
                let (Some(Scalar::Integer(grams)), Some(Scalar::Text(zone))) =
                    (call.arguments.get("grams"), call.arguments.get("zone"))
                else {
                    return Err(failed());
                };
                let (base, currency) = match zone.as_str() {
                    "us" => (400, "USD"),
                    "ca" => (600, "CAD"),
                    _ => return Err(failed()),
                };
                Fields::from([
                    ("fee".into(), Scalar::Integer(base + grams / 10)),
                    ("currency".into(), Scalar::Text(currency.into())),
                ])
            }
            _ => return Err(failed()),
        };
        Ok(result)
    }

    fn guarded_write(
        &mut self,
        call: &ToolCall,
        required: &Contracts,
    ) -> Result<Fields, WriteFailure> {
        if let Some(tool) = self.drift_at_commit {
            self.contracts
                .get_mut(tool)
                .expect("fixture contract")
                .version = "2".into();
        }
        // The fixture owns both the contracts and write log behind this exclusive borrow.
        if let Some(changed) = changed_contract(required, &self.contracts) {
            return Err(WriteFailure::ContractDrift(changed));
        }
        if self.deny_write {
            return Err(WriteFailure::Rejected(
                "fixture authorization denied".into(),
            ));
        }
        let Some(Scalar::Text(id)) = call.arguments.get("order_id") else {
            return Err(WriteFailure::Rejected("missing order ID".into()));
        };
        self.writes.push(call.clone());
        if self.lose_write_result {
            return Err(WriteFailure::Uncertain(
                "fixture lost the write response".into(),
            ));
        }
        if self.bad_write_result {
            return Ok(Fields::new());
        }
        Ok(Fields::from([(
            "receipt".into(),
            Scalar::Text(format!("quote-{id}")),
        )]))
    }
}
