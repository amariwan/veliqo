//! One-shot, thread local fault points for native tests. This module is absent from production.
use std::cell::Cell;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Point {
    Create,
    Write,
    Metadata,
    ReadBack,
    Sync,
    Swap,
    Swapped,
    Cleanup,
}

#[derive(Clone, Copy)]
enum Action {
    Error(i32),
    Exit,
}

thread_local! {
    static ARMED: Cell<Option<(Point, Action)>> = const { Cell::new(None) };
}

pub(crate) fn fail(point: Point, errno: i32) {
    ARMED.set(Some((point, Action::Error(errno))));
}

pub(crate) fn crash(point: Point) {
    ARMED.set(Some((point, Action::Exit)));
}

pub(crate) fn pending() -> bool {
    ARMED.get().is_some()
}

pub(crate) fn clear() {
    ARMED.set(None);
}

pub(crate) fn check(point: Point) -> io::Result<()> {
    match ARMED.get() {
        Some((armed, action)) if armed == point => {
            ARMED.set(None);
            match action {
                Action::Error(errno) => Err(io::Error::from_raw_os_error(errno)),
                Action::Exit => std::process::exit(91),
            }
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "faults_tests.rs"]
mod tests;
