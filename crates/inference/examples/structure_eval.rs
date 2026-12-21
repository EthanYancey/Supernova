use std::fs;

use supernova_inference::ObservedStructureEngine;
use supernova_inference::evaluation::{EvaluationCase, evaluate_cases};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let dataset_path = match (arguments.next(), arguments.next()) {
        (Some(flag), Some(path)) if flag == "--dataset" => path,
        _ => return Err("usage: structure_eval --dataset <cases.json>".into()),
    };
    if let Some(extra) = arguments.next() {
        return Err(format!("unknown argument: {extra}").into());
    }
    let cases: Vec<EvaluationCase> = serde_json::from_slice(&fs::read(dataset_path)?)?;
    let report = evaluate_cases(&ObservedStructureEngine, &cases)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
