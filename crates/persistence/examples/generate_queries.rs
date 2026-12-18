//! Print the registered SQL and migration history for the documentation build.
use veliqo_persistence::sql::{REGISTRY, migrations};

fn main() {
    println!("# SQL query registry\n");
    println!("Generated from the compiled SQL registry. Do not edit by hand.\n");
    println!("See [schema](../architecture/schema.md) for tables and indexes.\n");
    println!("## Migration history\n");
    for (name, history) in [
        ("Content index", migrations::INDEX_MIGRATIONS),
        ("Runtime queue", migrations::QUEUE_MIGRATIONS),
    ] {
        println!("### {name}\n");
        for migration in history {
            println!("- v{}: {}", migration.version, migration.description);
        }
        println!();
    }
    println!("## Registered statements\n");
    for query in REGISTRY {
        println!("### `{}`\n", query.name);
        println!(
            "{} Parameters: {}. Returns rows: {}.\n",
            query.description, query.params, query.rows
        );
        println!("```sql\n{}\n```\n", query.sql.trim());
    }
}
