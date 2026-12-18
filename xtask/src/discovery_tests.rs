use super::*;

#[test]
fn classifies_manifest_changes() {
    let manifest = json!({"src/a.rs": {"mtime": 100.0}, "src/b.rs": {"mtime": 100.0}});
    assert!(stale_entries(&manifest, &|_| Some(100.0)).is_empty());
    assert_eq!(
        stale_entries(&manifest, &|path| if path == "src/a.rs" {
            Some(101.5)
        } else {
            Some(100.0)
        })
        .len(),
        1
    );
    assert_eq!(
        stale_entries(&manifest, &|path| if path == "src/b.rs" {
            None
        } else {
            Some(100.0)
        })
        .len(),
        1
    );
    assert!(!stale_entries(&json!({}), &|_| Some(0.0)).is_empty());
}

#[test]
fn rejects_sensitive_indexed_sources() {
    for path in [
        "target/debug/x.rs",
        "/etc/passwd",
        "../outside.rs",
        ".env",
        "secrets.json",
        "certs/x.pem",
        ".codex/config.toml",
    ] {
        assert!(source_violation(path).is_some(), "{path}");
    }
    for path in ["crates/apfs/src/replace.rs", "AGENTS.md", ".env.example"] {
        assert!(source_violation(path).is_none(), "{path}");
    }
}

#[test]
fn keyword_pattern_is_bounded_and_escaped() {
    let pattern = keyword_pattern("where is the file identity revalidated");
    assert!(pattern.contains("identity"));
    assert!(pattern.contains("revalidated"));
    assert!(!pattern.contains("the"));
    assert_eq!(keyword_pattern("a b"), "a b");
}

#[test]
fn token_estimate_rounds_up() {
    assert_eq!(tokens(""), 0);
    assert_eq!(tokens("abcd"), 1);
    assert_eq!(tokens("abcde"), 2);
}

#[test]
fn positional_skips_option_values() {
    let args = ["--budget", "400", "where", "is", "x"]
        .map(str::to_owned)
        .to_vec();
    assert_eq!(positional(&args, &["--budget"]), ["where", "is", "x"]);
}
