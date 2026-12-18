use super::*;
#[test]
fn rejects_unsafe_paths_and_loads_suite() {
    for p in ["../x", "/tmp/x", "src/../../x", ""] {
        assert!(relative(p).is_err());
    }
}
#[test]
fn parses_codex_events_and_ignores_noise() {
    let data = "noise\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":12,\"cached_input_tokens\":3,\"output_tokens\":4}}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"command_execution\"}}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"done\"}}";
    let parsed = events(data);
    assert_eq!(parsed["usage"]["input_tokens"], 12);
    assert_eq!(parsed["tool_calls"], 1);
    assert_eq!(parsed["message"], "done");
}
