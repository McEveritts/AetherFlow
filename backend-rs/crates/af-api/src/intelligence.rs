mod ai_providers;
mod bandwidth;
mod catalog;
mod cli_agents;
mod flowai;
mod mediaflow;
mod metadata;
mod proposals;
mod scan_cursor;
mod telemetry;

#[cfg(test)]
mod audit_tests;
#[cfg(test)]
mod bandwidth_tests;
#[cfg(test)]
mod cli_provider_tests;
#[cfg(test)]
mod flowai_tests;
#[cfg(test)]
mod media_cluster_tests;
#[cfg(test)]
mod telemetry_tests;

pub(crate) use ai_providers::{
    call_configured_ai, clean_json_fence, is_forbidden_model_alias, is_self_target_ai_endpoint,
    is_valid_local_model_id, member_may_use_provider,
};
pub use ai_providers::{resolve_provider_settings, ChatMessage, ProposedAction, ProviderSettings};
pub use bandwidth::{bandwidth_analyze, bandwidth_apply};
pub(crate) use catalog::{configured_ai_providers, ProviderConfig};
pub use catalog::{get_ai_catalog, get_ai_providers_status};
pub use flowai::{ai_chat, ai_support, test_ai_connection};
pub use mediaflow::{
    approve_mediaflow_item, decline_mediaflow_item, get_mediaflow_queue, trigger_mediaflow_scan,
};
pub use metadata::{metadata_results, metadata_scan, metadata_status};
pub use telemetry::{
    analyze_predictions, bookmark_log, get_auth_metrics_history, get_bookmarks, get_log_sources,
    get_metrics_history, get_predictions, get_system_metrics_context, get_system_topology,
    query_metrics_history_rows, resolve_metrics_history_window_and_limit,
    METRICS_HISTORY_QUERY_SQL, METRICS_PREDICTIONS_HISTORY_SQL,
};
pub(crate) use telemetry::{filter_log_entries, infer_log_level, AUDIT_LOG_FALLBACK_SQL};
