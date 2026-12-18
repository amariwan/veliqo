use super::*;

#[test]
fn rejects_missing_duplicate_and_reversed_dependencies() {
    let packages = vec![
        ("veliqo-domain".into(), vec![]),
        ("veliqo".into(), vec!["veliqo-domain".into()]),
    ];
    let parse = |s: &str| documented(s).unwrap();
    assert!(
        validate(
            &parse("## Publication order\n1. \x60veliqo-domain\x60\n2. \x60veliqo\x60\n"),
            &packages
        )
        .is_ok()
    );
    assert!(
        validate(
            &parse("## Publication order\n1. \x60veliqo\x60\n2. \x60veliqo-domain\x60\n"),
            &packages
        )
        .is_err()
    );
    assert!(
        validate(
            &parse("## Publication order\n1. \x60veliqo\x60\n2. \x60veliqo\x60\n"),
            &packages
        )
        .is_err()
    );
}
