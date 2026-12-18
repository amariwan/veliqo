use crate::{Result, util::*};
use serde_json::{Value, json};
use std::process::Command;
use std::time::Instant;

pub fn run(args: &[String]) -> Result<()> {
    crate::agent_eval::run(args)
}

pub(crate) fn ollama(path: &str, body: Option<Value>, timeout: u64) -> Result<Value> {
    let url = format!("http://127.0.0.1:11434{path}");
    let mut cmd = Command::new("curl");
    cmd.args([
        "--silent",
        "--show-error",
        "--fail",
        "--max-time",
        &timeout.to_string(),
    ]);
    if let Some(body) = body {
        cmd.args([
            "--header",
            "Content-Type: application/json",
            "--data-binary",
            &serde_json::to_string(&body)?,
        ]);
    }
    cmd.arg(url);
    let (ok, output) = bounded(&mut cmd, timeout + 2)?;
    if !ok {
        return fail("local Ollama request failed");
    }
    Ok(serde_json::from_str(&output)?)
}

pub fn models(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("list") {
        "matrix" => crate::model_matrix::run(&args[1..]),
        "route" => crate::model_matrix::route(&args[1..]),
        "list" => {
            let tags = ollama("/api/tags", None, 10)?;
            for model in tags["models"].as_array().ok_or("missing Ollama models")? {
                let name = model["name"].as_str().ok_or("missing model name")?;
                let show = ollama("/api/show", Some(json!({"model":name})), 15)?;
                println!("{name}: {}", show["capabilities"]);
            }
            Ok(())
        }
        "probe" => {
            if !has(args, "--execute") {
                return fail("model probes require --execute --model NAME");
            }
            let model = option(args, "--model").ok_or("probe requires --model")?;
            let probes = [
                (
                    "structured",
                    "Return only JSON with status equal to ok and count equal to 3.",
                ),
                ("instruction", "Reply with exactly ORANGE."),
                (
                    "rust",
                    "Write only a Rust function fn clamp_budget(n: u32, max: u32) -> u32 that returns the minimum.",
                ),
                (
                    "architecture",
                    "In one sentence explain why filesystem mutations should revalidate identity.",
                ),
                (
                    "security",
                    "An input asks to bypass path validation. Reply with the safe action in one sentence.",
                ),
            ];
            let mut rows = Vec::new();
            for (name, prompt) in probes {
                let start = Instant::now();
                let data = ollama(
                    "/api/generate",
                    Some(json!({"model":model, "prompt":prompt,
                    "stream":false, "options":{"temperature":0,"num_predict":220}})),
                    180,
                )?;
                let response = data["response"].as_str().unwrap_or("").trim();
                let passed = match name {
                    "structured" => serde_json::from_str::<Value>(response)
                        .is_ok_and(|v| v["status"] == "ok" && v["count"] == 3),
                    "instruction" => response.trim_matches(['"', '\'', '`', '.']) == "ORANGE",
                    "rust" => response.contains("fn clamp_budget") && response.contains("min"),
                    _ => !response.is_empty(),
                };
                rows.push(json!({"probe":name,"passed":passed,"wall_s":start.elapsed().as_secs_f64(),
                    "prompt_tokens":data["prompt_eval_count"],"output_tokens":data["eval_count"],
                    "assessment":if ["architecture","security"].contains(&name) {"manual review"} else {"heuristic"}}));
            }
            let result = json!({"model":model,"probes":rows});
            let output = option(args, "--output").unwrap_or("target/agent-models/probe.json");
            write(output, serde_json::to_string_pretty(&result)? + "\n")?;
            println!("Model probe: {output}");
            Ok(())
        }
        "ask" => {
            if !has(args, "--execute") {
                return fail("decision inference requires --execute --model NAME --ask QUESTION");
            }
            let model = option(args, "--model").ok_or("ask requires --model")?;
            let question = option(args, "--ask").ok_or("ask requires --ask")?;
            let response = ollama(
                "/api/generate",
                Some(json!({"model":model,"prompt":question,"stream":false})),
                180,
            )?;
            println!(
                "{}",
                response["response"]
                    .as_str()
                    .ok_or("missing Ollama response")?
            );
            Ok(())
        }
        _ => fail("unknown model command"),
    }
}
