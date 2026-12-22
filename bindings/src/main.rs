//! Native driver for parity tests. One TYTX model and an array of independent requests.
use asqueel::raw::RawCompiler;
use serde_json::Value;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let mut compiler = RawCompiler::new(input["source"].as_str().ok_or("missing source")?)?;
    let plans = input["cases"]
        .as_array()
        .ok_or("missing cases")?
        .iter()
        .map(|case| compiler.compile(case.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    serde_json::to_writer(std::io::stdout().lock(), &plans)?;
    Ok(())
}
