use super::*;

#[test]
fn inline_test_modules_are_rejected_but_registrations_are_allowed() {
    let inline = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n}\n";
    assert_eq!(inline_test_modules(inline), [(1, "tests".to_owned())]);

    let visible = "#[cfg(test)]\npub(crate) mod helpers {\n}\n";
    assert_eq!(inline_test_modules(visible), [(1, "helpers".to_owned())]);

    let registration = "#[cfg(test)]\n#[path = \"tests.rs\"]\nmod tests;\n";
    assert!(inline_test_modules(registration).is_empty());

    let helper = "#[cfg(test)]\nthread_local! {\n    static FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };\n}\n";
    assert!(inline_test_modules(helper).is_empty());

    let same_line = "#[cfg(test)] mod tests {\n}\n";
    assert_eq!(inline_test_modules(same_line), [(1, "tests".to_owned())]);

    let brace_next_line = "#[cfg(all(test, unix))]\nmod tests\n{\n}\n";
    assert_eq!(
        inline_test_modules(brace_next_line),
        [(1, "tests".to_owned())]
    );
}

#[test]
fn inline_module_names_distinguish_declarations_from_uses() {
    assert_eq!(inline_module_name("mod tests {"), Some("tests"));
    assert_eq!(inline_module_name("pub mod tests {"), Some("tests"));
    assert_eq!(inline_module_name("pub(crate) mod tests {"), Some("tests"));
    assert_eq!(inline_module_name("mod tests;"), None);
    assert_eq!(inline_module_name("// mod tests {"), None);
    assert_eq!(inline_module_name("thread_local! {"), None);
}

#[test]
fn test_only_paths_are_excluded_from_the_layout_check() {
    assert!(test_only_path(std::path::Path::new("tests/cli.rs")));
    assert!(test_only_path(std::path::Path::new(
        "crates/domain/src/access_tests.rs"
    )));
    assert!(!test_only_path(std::path::Path::new(
        "crates/domain/src/access.rs"
    )));
    assert!(!test_only_path(std::path::Path::new(
        "crates/core/test_support/sandbox.rs"
    )));
}
