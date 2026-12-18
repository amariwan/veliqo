//! SQL owned by the runtime job queue.
//!
//! The queue adopts the verified legacy schema and applies its version marker
//! transactionally. Query text is embedded from the runtime SQL directory.

/// The complete queue schema, including its connection pragmas.
pub const SCHEMA: &str = include_str!("../../sql/runtime/schema.sql");

/// Version 1 adopts the original unversioned queue after verifying its schema.
pub const FINALIZE: &str = include_str!("../../sql/runtime/finalize.sql");
