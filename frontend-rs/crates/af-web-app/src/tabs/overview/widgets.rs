//! Reusable telemetry surfaces and administrator capacity analysis.
mod capacity;
mod data_usage;
mod gauge;
mod storage_gpu;
mod summary;

pub(super) use capacity::CapacityPredictions;
pub(super) use data_usage::DataUsageHistory;
pub(super) use storage_gpu::StorageGpuTelemetry;
pub(super) use summary::TelemetrySummary;
