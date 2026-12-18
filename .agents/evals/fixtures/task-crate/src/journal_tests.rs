    use super::*;

    #[test]
    fn begin_starts_writing() {
        assert_eq!(next_state(State::Idle, Event::Begin), Some(State::Writing));
    }

    #[test]
    fn commit_requires_writing() {
        assert_eq!(next_state(State::Idle, Event::Commit), None);
        assert_eq!(
            next_state(State::Writing, Event::Commit),
            Some(State::Committed)
        );
    }

    #[test]
    fn abort_rolls_back() {
        assert_eq!(
            next_state(State::Writing, Event::Abort),
            Some(State::RolledBack)
        );
    }

    #[test]
    fn reset_returns_to_idle() {
        assert_eq!(
            next_state(State::Committed, Event::Reset),
            Some(State::Idle)
        );
        assert_eq!(
            next_state(State::RolledBack, Event::Reset),
            Some(State::Idle)
        );
    }
