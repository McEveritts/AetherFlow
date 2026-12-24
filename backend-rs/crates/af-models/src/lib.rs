pub mod ai_models;
pub mod api_assistant;
pub mod api_backups;
pub mod api_cluster;
pub mod api_files;
pub mod api_mediaflow;
pub mod api_network;
pub mod api_notifications;
pub mod api_quotas;
pub mod api_services;
pub mod api_session;
pub mod api_settings;
pub mod api_shares;
pub mod api_streaming;
pub mod api_topology;
pub mod api_updates;
pub mod api_users;
pub mod app_metadata;
mod constant_time;
pub use constant_time::constant_time_eq;
#[cfg(not(target_arch = "wasm32"))]
pub mod crash;
mod lenient;
pub mod live_events;
mod marketplace;
pub mod md5;
pub mod secret_zeroize;
mod update_channels;
pub use secret_zeroize::{SecretBytes, SecretString};
#[cfg(not(target_arch = "wasm32"))]
pub mod package_receipts;
#[cfg(not(target_arch = "wasm32"))]
pub use package_receipts::{
    format_retained_package_receipt, inspect_canonical_package_receipt, inspect_package_receipts,
    inspect_receipt_file, inspect_retained_receipt_file, parse_port_from_receipt_content,
    read_package_receipt_port, read_receipt_file_bounded, resolve_package_fs_root,
    resolve_package_lock_name, resolve_package_lock_paths, resolve_path_for_fs_root,
    retained_receipt_path_for_canonical, PackageLockPaths, PackageReceiptStatus,
    MAX_PACKAGE_RECEIPT_BYTES,
};
#[cfg(not(target_arch = "wasm32"))]
mod paths;
pub mod peer_managed;
mod runner;
#[cfg(any(feature = "secret-redaction", test))]
pub mod secret_redaction;
mod telemetry;
pub mod transcode_apps;

pub use marketplace::*;
#[cfg(not(target_arch = "wasm32"))]
pub use paths::*;
pub use runner::*;
pub use telemetry::*;
pub use update_channels::*;

pub(crate) fn is_zero_i32(val: &i32) -> bool {
    *val == 0
}

pub(crate) fn is_false(val: &bool) -> bool {
    !*val
}

pub(crate) fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests;
