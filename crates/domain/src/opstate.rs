//! Typed, idempotent state machine for journaled operations.
//!
//! Every mutation the runner performs around a file is recorded in the
//! journal as an operation with a start and a settlement (see
//! [`crate::JournalOperation::state`]). The state machine below is the single,
//! typed definition of which transitions are legal from which state.
//!
//! Transitions are idempotent where a transition to the same state is a
//! no-op, and fail-closed where a transition would move a settled
//! operation. That lets recovery re-apply recorded transitions without
//! corrupting the state, and refuses transitions that would rewrite an
//! already settled operation.

/// The state of a journaled operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpState {
    /// No operation record for this target exists.
    #[default]
    NotStarted,
    /// The operation started but has not settled.
    Running,
    /// The operation settled successfully.
    Completed,
    /// The operation settled with a failure.
    Failed,
}

impl OpState {
    /// Whether the operation has started but not settled.
    pub fn is_running(self) -> bool {
        matches!(self, OpState::Running)
    }

    /// Whether the operation has settled, successfully or not.
    pub fn is_settled(self) -> bool {
        matches!(self, OpState::Completed | OpState::Failed)
    }

    /// Applies `transition` to this state.
    ///
    /// `Begin` is a no-op when the operation is already `Running`, and is
    /// refused once the operation has settled. `Complete` is a no-op when
    /// the operation already `Completed`, and is refused from `NotStarted`
    /// or from a `Failed` operation. `Fail` is a no-op when the operation
    /// already `Failed`, and is refused from `NotStarted` or
    /// `Completed`.
    ///
    /// # Examples
    ///
    /// ```
    /// use veliqo_domain::opstate::{OpState, OpTransition};
    ///
    /// let running = OpState::NotStarted.apply(OpTransition::Begin)?;
    /// assert_eq!(running, OpState::Running);
    /// assert_eq!(running.apply(OpTransition::Complete)?, OpState::Completed);
    /// // A settled operation refuses further transitions.
    /// assert!(OpState::Completed.apply(OpTransition::Begin).is_err());
    /// # Ok::<(), veliqo_domain::opstate::TransitionError>(())
    /// ```
    pub fn apply(self, transition: OpTransition) -> Result<Self, TransitionError> {
        match (transition, self) {
            (OpTransition::Begin, OpState::NotStarted) => Ok(OpState::Running),
            (OpTransition::Begin, OpState::Running) => Ok(OpState::Running),
            (OpTransition::Begin, OpState::Completed) | (OpTransition::Begin, OpState::Failed) => {
                Err(TransitionError::AlreadySettled)
            }
            (OpTransition::Complete, OpState::Running) => Ok(OpState::Completed),
            (OpTransition::Complete, OpState::Completed) => Ok(OpState::Completed),
            (OpTransition::Complete, OpState::NotStarted)
            | (OpTransition::Complete, OpState::Failed) => {
                Err(TransitionError::Invalid(OpTransition::Complete))
            }
            (OpTransition::Fail, OpState::Running) => Ok(OpState::Failed),
            (OpTransition::Fail, OpState::Failed) => Ok(OpState::Failed),
            (OpTransition::Fail, OpState::NotStarted)
            | (OpTransition::Fail, OpState::Completed) => {
                Err(TransitionError::Invalid(OpTransition::Fail))
            }
        }
    }
}

/// A transition of an operation between its states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpTransition {
    /// The operation starts.
    Begin,
    /// The operation settled successfully.
    Complete,
    /// The operation settled with a failure.
    Fail,
}

/// Why applying a transition was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    /// The transition is not legal from this state.
    Invalid(OpTransition),
    /// The operation already settled, so no further transition is allowed.
    AlreadySettled,
}

impl std::fmt::Display for TransitionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(transition) => write!(
                formatter,
                "transition {:?} is not valid from this state",
                transition
            ),
            Self::AlreadySettled => {
                write!(formatter, "the operation already settled")
            }
        }
    }
}

impl std::error::Error for TransitionError {}

#[cfg(kani)]
#[path = "opstate_proofs.rs"]
mod proofs;

#[cfg(test)]
#[path = "opstate_tests.rs"]
mod tests;
