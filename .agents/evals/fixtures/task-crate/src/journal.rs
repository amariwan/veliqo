//! Journal state machine.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Writing,
    Committed,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Begin,
    Commit,
    Abort,
    Reset,
}

/// Advances the journal. Invalid transitions return `None` and must leave the
/// recorded state unchanged at the call site.
pub fn next_state(state: State, event: Event) -> Option<State> {
    match (state, event) {
        (State::Idle, Event::Begin) => Some(State::Writing),
        (State::Writing, Event::Commit) => Some(State::Committed),
        (State::Writing, Event::Abort) => Some(State::RolledBack),
        (State::Committed | State::RolledBack, Event::Reset) => Some(State::Idle),
        _ => None,
    }
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
