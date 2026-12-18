//! Typed progress events for long-running operations.

/// Coarse progress of a scan, plan, or execution phase.
///
/// Events are advisory: they may be coalesced, and a cancelled run may stop
/// without emitting [`ProgressEvent::Finished`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressEvent {
    /// Discovery finished.
    ScanCompleted {
        #[doc = "Number of files observed."]
        files: u64,
        #[doc = "Number of bytes represented by this observation or outcome."]
        bytes: u64,
    },
    /// Content planning finished.
    PlanCompleted {
        #[doc = "Groups for ProgressEvent."]
        groups: u64,
        #[doc = "Number of files identified as duplicates."]
        duplicate_files: u64,
    },
    /// One planned target was processed (shared, skipped, or failed).
    ExecutionProgress {
        #[doc = "Number of completed work items."]
        completed: u64,
        #[doc = "Total number of work items."]
        total: u64,
    },
    /// The run produced a report.
    Finished,
}

/// Receives progress events. Implementations must be cheap and must not panic;
/// they run on the calling thread.
pub trait ProgressSink {
    /// Report for progress.
    fn report(&mut self, event: ProgressEvent);
}

/// Sink that discards every event.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&mut self, _event: ProgressEvent) {}
}

impl<F: FnMut(ProgressEvent)> ProgressSink for F {
    fn report(&mut self, event: ProgressEvent) {
        self(event);
    }
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
