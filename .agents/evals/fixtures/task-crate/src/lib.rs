//! Small Veliqo-style modules used by the reproducible agent evaluation suite.
//!
//! Every function is pure, so a task can seed a defect and grade the repair
//! with the module's own tests.

pub mod budget;
pub mod chunk;
pub mod identity;
pub mod journal;
pub mod path;
