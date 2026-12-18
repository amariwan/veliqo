use super::*;
#[test]
fn legacy_context_cases() {
    let (sections, used) = assemble(
        &[
            ("a".into(), "alpha\n\nshared".into()),
            ("b".into(), "shared\n\nbeta".into()),
        ],
        1000,
    );
    assert_eq!(sections[1]["content"], "beta");
    assert!(used <= 1000);
    let (sections, used) = assemble(&[("a".into(), "word ".repeat(5000))], 100);
    assert!(used <= 100);
    assert!(
        sections[0]["content"]
            .as_str()
            .unwrap()
            .contains("[truncated]")
    );
    let src = "fn target() {\n let s = \"}\";\n done();\n}\nfn after() {}";
    let result = symbol(src, "target").unwrap().unwrap();
    assert!(result.contains("done()") && !result.contains("after"));
    assert!(symbol(src, "missing").unwrap().is_none());
}
