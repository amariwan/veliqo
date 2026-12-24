//! Shared bounds for hashing buffers and concurrent file reads.
//!
//! These limits cover work admitted through this budget, not the operating
//! system's page cache or memory used by other processes.
use std::{
    io,
    sync::{Condvar, Mutex},
    time::Duration,
};

/// Peak and current reservations made through one budget.
#[derive(Debug, Default, Clone, Copy)]
pub struct Usage {
    /// Currently reserved buffer bytes.
    pub memory_bytes: u64,
    /// Highest concurrent buffer reservation.
    pub peak_memory_bytes: u64,
    /// Currently admitted read operations.
    pub reads: u64,
    /// Highest concurrent read count.
    pub peak_reads: u64,
}

/// A shared admission limit. Reservations are released when their guard drops.
#[derive(Debug)]
pub struct Budget {
    memory: u64,
    reads: u64,
    usage: Mutex<Usage>,
    available: Condvar,
}

enum Kind {
    Memory(u64),
    Read,
}

/// An admitted reservation.
pub struct Reservation<'a> {
    budget: &'a Budget,
    kind: Kind,
}

impl Budget {
    /// Create a budget with nonzero memory and read concurrency limits.
    pub fn new(memory_bytes: u64, reads: u64) -> io::Result<Self> {
        if memory_bytes == 0 || reads == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty resource budget",
            ));
        }
        Ok(Self {
            memory: memory_bytes,
            reads,
            usage: Mutex::new(Usage::default()),
            available: Condvar::new(),
        })
    }

    /// Observe reservations without changing them.
    pub fn usage(&self) -> io::Result<Usage> {
        self.usage
            .lock()
            .map(|u| *u)
            .map_err(|_| io::Error::other("budget poisoned"))
    }

    /// Maximum number of bytes this budget can reserve at once.
    pub fn memory_limit(&self) -> u64 {
        self.memory
    }

    /// Reserve memory before allocating a buffer.
    pub fn reserve_memory(
        &self,
        bytes: u64,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Reservation<'_>> {
        if bytes == 0 || bytes > self.memory {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "buffer exceeds budget",
            ));
        }
        self.reserve(Kind::Memory(bytes), cancelled)
    }

    /// Admit one read. Waiting is interruptible.
    pub fn reserve_read(&self, cancelled: &impl Fn() -> bool) -> io::Result<Reservation<'_>> {
        self.reserve(Kind::Read, cancelled)
    }

    fn reserve(&self, kind: Kind, cancelled: &impl Fn() -> bool) -> io::Result<Reservation<'_>> {
        let mut usage = self
            .usage
            .lock()
            .map_err(|_| io::Error::other("budget poisoned"))?;
        loop {
            if cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match kind {
                Kind::Memory(bytes) if bytes <= self.memory - usage.memory_bytes => {
                    usage.memory_bytes += bytes;
                    usage.peak_memory_bytes = usage.peak_memory_bytes.max(usage.memory_bytes);
                    break;
                }
                Kind::Read if usage.reads < self.reads => {
                    usage.reads += 1;
                    usage.peak_reads = usage.peak_reads.max(usage.reads);
                    break;
                }
                _ => {}
            }
            usage = self
                .available
                .wait_timeout(usage, Duration::from_millis(10))
                .map_err(|_| io::Error::other("budget poisoned"))?
                .0;
        }
        Ok(Reservation { budget: self, kind })
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut usage = self.budget.usage.lock().unwrap_or_else(|e| e.into_inner());
        match self.kind {
            Kind::Memory(bytes) => usage.memory_bytes -= bytes,
            Kind::Read => usage.reads -= 1,
        }
        self.budget.available.notify_all();
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
