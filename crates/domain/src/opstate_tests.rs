use super::*;
use proptest::prelude::*;

#[test]
fn state_queries_and_error_messages_cover_all_variants() {
    for (state, running, settled) in [
        (OpState::NotStarted, false, false),
        (OpState::Running, true, false),
        (OpState::Completed, false, true),
        (OpState::Failed, false, true),
    ] {
        assert_eq!(state.is_running(), running);
        assert_eq!(state.is_settled(), settled);
    }
    assert_eq!(
        TransitionError::AlreadySettled.to_string(),
        "the operation already settled"
    );
    assert_eq!(
        TransitionError::Invalid(OpTransition::Complete).to_string(),
        "transition Complete is not valid from this state"
    );
}

#[test]
fn begin_moves_not_started_to_running() {
    assert_eq!(
        OpState::NotStarted.apply(OpTransition::Begin).unwrap(),
        OpState::Running
    );
}

#[test]
fn transitions_are_idempotent() {
    let running = OpState::NotStarted.apply(OpTransition::Begin).unwrap();
    assert_eq!(running.apply(OpTransition::Begin).unwrap(), running);
    assert_eq!(
        running.apply(OpTransition::Complete).unwrap(),
        OpState::Completed
    );
    assert_eq!(
        OpState::Completed.apply(OpTransition::Complete).unwrap(),
        OpState::Completed
    );
    assert_eq!(
        OpState::Failed.apply(OpTransition::Fail).unwrap(),
        OpState::Failed
    );
}

#[test]
fn settled_operations_refuse_further_transitions() {
    assert_eq!(
        OpState::Completed.apply(OpTransition::Begin),
        Err(TransitionError::AlreadySettled)
    );
    assert_eq!(
        OpState::Failed.apply(OpTransition::Complete),
        Err(TransitionError::Invalid(OpTransition::Complete))
    );
    assert_eq!(
        OpState::Completed.apply(OpTransition::Fail),
        Err(TransitionError::Invalid(OpTransition::Fail))
    );
    assert_eq!(
        OpState::NotStarted.apply(OpTransition::Complete),
        Err(TransitionError::Invalid(OpTransition::Complete))
    );
    assert_eq!(
        OpState::Failed.apply(OpTransition::Fail).unwrap(),
        OpState::Failed
    );
}

#[test]
fn failure_cannot_be_completed() {
    let failed = OpState::Running.apply(OpTransition::Fail).unwrap();
    assert_eq!(
        failed.apply(OpTransition::Complete),
        Err(TransitionError::Invalid(OpTransition::Complete))
    );
}

proptest::proptest! {
    #[test]
    fn transitions_are_monotonic(
        state in prop_oneof![
            Just(OpState::NotStarted),
            Just(OpState::Running),
            Just(OpState::Completed),
            Just(OpState::Failed),
        ],
        transition in prop_oneof![
            Just(OpTransition::Begin),
            Just(OpTransition::Complete),
            Just(OpTransition::Fail),
        ],
    ) {
        let next = state.apply(transition);
        match next {
            Ok(next) => {
                // A transition may only move to a state at least as
                // advanced: running -> completed/failed, settled stays.
                let advanced = matches!(
                    (transition, next),
                    (OpTransition::Begin, OpState::Running)
                        | (OpTransition::Complete, OpState::Completed)
                        | (OpTransition::Fail, OpState::Failed)
                );
                prop_assert!(advanced, "transition {transition:?} from {state:?} gave {next:?}");
            }
            Err(_) => {
                prop_assert!(state.is_settled() || matches!(transition, OpTransition::Complete | OpTransition::Fail));
            }
        }
    }
}
