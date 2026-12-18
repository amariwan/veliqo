use super::*;

#[test]
fn mermaid_kind_ignores_comments_and_frontmatter() {
    assert_eq!(mermaid_kind("flowchart LR\n  A --> B"), "flowchart");
    assert_eq!(
        mermaid_kind("%%{init: {\"theme\": \"dark\"}}%%\nstateDiagram-v2"),
        "stateDiagram-v2"
    );
    assert_eq!(
        mermaid_kind("---\ntitle: example\n---\nerDiagram"),
        "erDiagram"
    );
    assert_eq!(mermaid_kind("\n%% only a comment\n"), "");
}

#[test]
fn only_generated_release_reports_are_deferred_in_sealed_sources() {
    for report in ["RELEASE_EVIDENCE.json", "RELEASE_READINESS.md"] {
        assert!(deferred_release_document(Path::new(report), true));
        assert!(!deferred_release_document(Path::new(report), false));
    }
    assert!(!deferred_release_document(
        Path::new("docs/RELEASE_READINESS.md"),
        true
    ));
    assert!(!deferred_release_document(Path::new("README.md"), true));
}
