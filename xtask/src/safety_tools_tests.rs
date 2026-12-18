use super::{Lease, equivalent_safety_module_links, selected_source};

#[test]
fn only_the_approved_module_link_qualifications_are_equivalent() {
    let previous = "//! [`ExecutionPermit`] [`ExecutingTransaction`] \
            [`DescriptorObservation`] [`Postcondition`] [`KernelState::RecoveryRequired`]\n\nfn mutate() {}\n";
    let mut current = previous.to_owned();
    for name in [
        "ExecutionPermit",
        "ExecutingTransaction",
        "DescriptorObservation",
        "Postcondition",
        "KernelState::RecoveryRequired",
    ] {
        let link = format!("[`{name}`]");
        current = current.replace(&link, &format!("{link}(crate::safety::{name})"));
    }
    assert!(equivalent_safety_module_links(
        previous.as_bytes(),
        current.as_bytes()
    ));
    let changed_code = current.replace("mutate()", "mutate(x: bool)");
    assert!(!equivalent_safety_module_links(
        previous.as_bytes(),
        changed_code.as_bytes()
    ));
    let changed_docs = current.replace("//!", "//! altered");
    assert!(!equivalent_safety_module_links(
        previous.as_bytes(),
        changed_docs.as_bytes()
    ));
}

#[test]
fn lease_can_be_reacquired_after_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.lock");
    let lease = Lease::acquire(path.clone()).unwrap();
    assert!(Lease::acquire(path.clone()).is_err());
    drop(lease);
    assert!(Lease::acquire(path).is_ok());
}

#[test]
fn digest_selection_covers_sources_and_build_inputs() {
    for path in [
        "crates/domain/src/lib.rs",
        "xtask/src/main.rs",
        "verification/verus/evidence_model.rs",
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
        ".github/workflows/release.yml",
        "verification/core-sdk.toml",
        "scripts/verify_linux_filesystems.sh",
    ] {
        assert!(selected_source(path), "{path}");
    }
    for path in [
        "docs/architecture/safety-kernel.md",
        "scripts/unselected.mjs",
        "crates/domain/src/notes.txt",
        "target/debug/xtask",
        "README.md",
    ] {
        assert!(!selected_source(path), "{path}");
    }
}
