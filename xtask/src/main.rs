//! Repository engineering commands. The production crates do not depend on this package.

mod agent_context;
mod agent_eval;
mod agent_loop;
mod agents;
mod benchmark;
mod benchmark_docs;
mod coordinator;
mod coordinator_integration;
mod coordinator_missions;
mod coordinator_snapshot;
mod core_sdk;
mod coverage;
mod discovery;
mod distribution;
mod docs;
mod engineering;
mod handoff;
mod local_agents;
mod model_matrix;
mod order;
mod publication;
mod publication_plan;
mod readiness;
mod release;
mod report;
mod safety_bench;
mod safety_tools;
mod site;
mod trust;
mod util;
mod verification;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(name = "cargo xtask", version, about = "Veliqo repository engineering")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Ci(Args),
    Verify(Args),
    Release(Args),
    Publication(Args),
    Evidence(Args),
    Docs(Args),
    Deps(Args),
    Security(Args),
    Agents(Args),
    Benchmark(Args),
    Coordinator(Args),
}

#[derive(clap::Args)]
struct Args {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let workspace = match (
        &cli.command,
        std::env::var_os("VELIQO_COORDINATOR_SNAPSHOT"),
    ) {
        (Command::Coordinator(_), Some(path)) => std::path::PathBuf::from(path),
        _ => util::root(),
    };
    let result = std::env::set_current_dir(workspace)
        .map_err(Into::into)
        .and_then(|()| match cli.command {
            Command::Ci(a) => engineering::ci(&a.args),
            Command::Verify(a) => engineering::verify(&a.args),
            Command::Release(a) => release::run(&a.args),
            Command::Publication(a) => publication::run(&a.args),
            Command::Evidence(a) => release::evidence(&a.args),
            Command::Docs(a) => docs::run(&a.args),
            Command::Deps(a) => engineering::deps(&a.args),
            Command::Security(a) => engineering::security(&a.args),
            Command::Agents(a) => agents::run(&a.args),
            Command::Benchmark(a) => benchmark::run(&a.args),
            Command::Coordinator(a) => coordinator::run(&a.args),
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            error
                .downcast_ref::<util::ChildExit>()
                .map_or(ExitCode::FAILURE, |exit| ExitCode::from(exit.0))
        }
    }
}
