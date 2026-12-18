//! Low-level APFS primitives. Available on macOS only.
#[cfg(target_os = "macos")]
pub mod compress;
#[cfg(target_os = "macos")]
pub mod dedupe;
#[cfg(all(test, target_os = "macos"))]
mod faults;
#[cfg(target_os = "macos")]
pub mod recovery;
#[cfg(target_os = "macos")]
pub mod replace;
#[cfg(target_os = "macos")]
pub mod scan;
#[cfg(target_os = "macos")]
pub mod sys;
pub use veliqo_domain::{interrupted, set_interrupted, size as format_size};
#[cfg(target_os = "macos")]
pub mod runner;
