use std::{env, fs, process::ExitCode};

use serde::Deserialize;
use verified_workflow_replay::{Contracts, Trace, compile};

#[derive(Deserialize)]
struct Suite {
    contracts: Contracts,
    training: Vec<Trace>,
    held_out: Vec<Trace>,
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 2 || args[0] != "verify" {
        return Err("usage: agent-workflow-replay verify <suite.json>".into());
    }
    let text = fs::read_to_string(&args[1]).map_err(|error| error.to_string())?;
    let suite: Suite = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    compile(&suite.training, &suite.contracts)
        .and_then(|candidate| candidate.verify(&suite.held_out))
        .map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::json!({"verified":true,"held_out":suite.held_out.len()})
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}
