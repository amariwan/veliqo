//! Generate documentation from freshly migrated databases.
use veliqo_persistence::{ChunkIndex, IndexConfig, diagnostics::Database, runtime::Queue};

mod support;
use support::Scratch;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = Scratch::new()?;
    let index = scratch.0.join("index.sqlite");
    drop(ChunkIndex::open(&IndexConfig::new(index.clone()), 1)?);
    drop(Queue::open(&scratch.0)?);
    let queue = scratch.0.join("runtime.sqlite");
    println!("# Persistence schemas\n");
    println!(
        "Generated with `cargo run --locked -p veliqo-persistence --example generate_schema`.\n"
    );
    let mut out = String::new();
    for (name, path) in [("Content index", index), ("Runtime queue", queue)] {
        let schema = Database::open_read_only(&path)?.export_schema()?;
        let schema = schema
            .strip_prefix("# Persistence schema\n\n")
            .unwrap_or(&schema);
        out.push_str(&format!("## {name}\n\n"));
        // The export is standalone Markdown; demote its sections one level so
        // they nest under the per-database heading used here.
        out.push_str(&schema.replace("\n## ", "\n### "));
        out.push('\n');
    }
    println!("{}", out.trim_end());
    Ok(())
}
