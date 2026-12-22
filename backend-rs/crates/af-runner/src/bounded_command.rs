//! Bounded command capture with supervised process-group cleanup (`SEC-02`).
//!
//! Re-exports the crate-DAG-lowest process-group supervisor from
//! [`af_release::process_group`] so `af-runner` and `af-release` share a single
//! tracked implementation.

pub use af_release::process_group::*;
