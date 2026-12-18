use super::*;

#[test]
fn hook_protocol_matches_previous_tool() {
    let start = hook_response(&json!({"hook_event_name":"SessionStart"})).unwrap();
    assert_eq!(start["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert_eq!(
        start["hookSpecificOutput"]["additionalContext"],
        "Veliqo project rules are in AGENTS.md. Use matching skills in .agents/skills and review agents in .codex/agents. Preserve data integrity and concurrent work. Do not publish without authorization."
    );
    for (command, reason) in [
        (
            "rm -rf target",
            "Recursive forced deletion requires explicit review.",
        ),
        (
            "sudo /bin/rm --recursive --force /somewhere",
            "Recursive forced deletion requires explicit review.",
        ),
        (
            "echo done && git -C . reset --hard",
            "A hard reset can discard concurrent work.",
        ),
        (
            "git clean -fdx",
            "Forced Git cleanup can delete untracked work.",
        ),
        (
            "git push --force-with-lease origin main",
            "A force push can overwrite remote history.",
        ),
        (
            "diskutil apfs deleteVolume disk4s1",
            "Disk or volume destruction requires explicit review.",
        ),
        (
            "newfs_apfs /dev/disk4",
            "Filesystem creation requires explicit review.",
        ),
        (
            "dd if=input of=/dev/rdisk4",
            "Writing directly to a disk requires explicit review.",
        ),
    ] {
        let event = json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":command}});
        assert_eq!(
            hook_response(&event).unwrap(),
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":reason}}),
            "{command}"
        );
    }
    for command in [
        "git status --short",
        "git clean -nfd",
        "git push origin main",
        "echo 'rm -rf /'",
        "rg 'git reset --hard' docs",
        "cargo test --workspace --locked",
        "diskutil info /",
    ] {
        let event = json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":command}});
        assert_eq!(hook_response(&event).unwrap(), json!({}), "{command}");
    }
    assert_eq!(
        hook_response(&json!({"hook_event_name":"PreToolUse","tool_name":"other"})).unwrap(),
        json!({})
    );
    assert!(hook_response(&json!([])).is_err());
}

#[test]
fn direct_destructive_commands_are_blocked() {
    for cmd in [
        "sudo rm -rf /tmp/x",
        "git -C repo reset --hard",
        "echo ok && git push --force",
        "diskutil eraseDisk APFS x disk2",
        "dd of=/dev/disk2",
    ] {
        assert!(destructive(cmd).is_some(), "{cmd}");
    }
    for cmd in [
        "git clean -n -f",
        "echo 'rm -rf /tmp/x'",
        "rm -- -rf",
        "git status",
    ] {
        assert!(destructive(cmd).is_none(), "{cmd}");
    }
}
#[test]
fn publication_scan_rejects_credentials() {
    let sample = ["gh", "p_", &"a".repeat(36)].concat();
    assert!(!crate::publication::inspect("sample", sample.as_bytes()).is_empty());
}
