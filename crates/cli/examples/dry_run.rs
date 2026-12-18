use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn main() {
    let config = OptimizeConfig {
        paths: std::env::args_os().skip(1).map(Into::into).collect(),
        dry_run: true,
        ..Default::default()
    };
    if config.paths.is_empty() {
        eprintln!("usage: cargo run -p veliqo-cli --example dry_run -- <path>...");
        std::process::exit(2);
    }
    let report = Optimizer::new()
        .optimize(&config, &CancellationToken::new())
        .expect("optimize");
    println!("{}", report.to_json());
}
