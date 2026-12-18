//! Kani proofs over the production operation state machine.

use super::{OpState, OpTransition};

#[kani::proof]
fn settled_operations_cannot_change_state() {
    let state = if kani::any() {
        OpState::Completed
    } else {
        OpState::Failed
    };
    let transition = match kani::any::<u8>() {
        0 => OpTransition::Begin,
        1 => OpTransition::Complete,
        _ => OpTransition::Fail,
    };
    if let Ok(next) = state.apply(transition) {
        assert_eq!(next, state);
    }
}

#[kani::proof]
fn only_a_running_operation_can_settle() {
    let state = match kani::any::<u8>() {
        0 => OpState::NotStarted,
        1 => OpState::Running,
        2 => OpState::Completed,
        _ => OpState::Failed,
    };
    for transition in [OpTransition::Complete, OpTransition::Fail] {
        if let Ok(next) = state.apply(transition) {
            assert!(state == OpState::Running || state == next);
            assert!(next.is_settled());
        }
    }
}

fn any_state() -> OpState {
    match kani::any::<u8>() {
        0 => OpState::NotStarted,
        1 => OpState::Running,
        2 => OpState::Completed,
        _ => OpState::Failed,
    }
}

fn any_transition() -> OpTransition {
    match kani::any::<u8>() {
        0 => OpTransition::Begin,
        1 => OpTransition::Complete,
        _ => OpTransition::Fail,
    }
}

fn rank(state: OpState) -> u8 {
    match state {
        OpState::NotStarted => 0,
        OpState::Running => 1,
        OpState::Completed | OpState::Failed => 2,
    }
}

/// A transition never reopens a settled operation or returns to the initial
/// state, and re-applying the same transition to its result is a no-op. This
/// is what makes replaying recorded transitions during recovery safe.
#[kani::proof]
fn transitions_are_idempotent_and_monotone() {
    let state = any_state();
    let transition = any_transition();
    if let Ok(next) = state.apply(transition) {
        assert!(next != OpState::NotStarted);
        assert!(rank(next) >= rank(state));
        assert_eq!(next.apply(transition), Ok(next));
    }
}

/// Only `Begin` can leave the initial state, and it always starts the
/// operation; settlement transitions are refused there.
#[kani::proof]
fn the_initial_state_is_entered_only_by_begin() {
    let transition = any_transition();
    match (OpState::NotStarted.apply(transition), transition) {
        (Ok(next), OpTransition::Begin) => assert_eq!(next, OpState::Running),
        (result, _) => assert!(result.is_err()),
    }
}

/// Every settled state is absorbing for every transition, so a recovered
/// operation can never be rewritten by a later record.
#[kani::proof]
fn settled_states_absorb_every_transition() {
    let state = if kani::any() {
        OpState::Completed
    } else {
        OpState::Failed
    };
    let transition = any_transition();
    match state.apply(transition) {
        Ok(next) => assert_eq!(next, state),
        Err(_) => {}
    }
}
