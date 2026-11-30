//! Plain-language messages for the FlowAI provider error codes.
use super::catalog::provider_label;
use crate::state::AppContext;
use crate::tabs::l10n::{tt, tt_with};
use af_web_core::api::ApiError;

/// The catalog key explaining a FlowAI error code. Every one of these is fixed
/// on the provider's settings row.
pub(crate) fn error_key(code: &str) -> Option<&'static str> {
    Some(match code {
        "AI_CLI_NOT_INSTALLED" => "FlowAISettings.errorCliNotInstalled",
        "AI_CLI_NOT_LOGGED_IN" => "FlowAISettings.errorCliNotLoggedIn",
        "AI_PROVIDER_DISABLED" => "FlowAISettings.errorProviderDisabled",
        "AI_CLI_TIMEOUT" => "FlowAISettings.errorCliTimeout",
        "AI_CLI_BUSY" => "FlowAISettings.errorCliBusy",
        "AI_CLI_FAILED" => "FlowAISettings.errorCliFailed",
        "AI_MODEL_PROVIDER_MISMATCH" => "FlowAISettings.errorModelMismatch",
        "INVALID_AI_PROVIDER" => "FlowAISettings.errorInvalidProvider",
        "ENDPOINT_KEY_REBIND_DENIED" => "FlowAISettings.errorEndpointRebind",
        _ => return None,
    })
}

/// The mapped explanation for `error`, or the translated server message.
pub(crate) fn user_message(context: AppContext, error: &ApiError, provider: &str) -> String {
    match error.code.as_deref().and_then(error_key) {
        Some(key) => tt_with(
            context,
            key,
            &[("provider", &provider_label(context, provider))],
        ),
        None => tt(context, &error.message),
    }
}

/// Server text worth showing under the explanation: the CLI's redacted output.
pub(crate) fn detail(error: &ApiError) -> Option<String> {
    (error.code.as_deref() == Some("AI_CLI_FAILED") && !error.message.trim().is_empty())
        .then(|| error.message.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppContext;
    use leptos::prelude::*;

    #[test]
    fn every_provider_error_code_has_a_translated_explanation() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            context.locale.set("en".into());
            for code in [
                "AI_CLI_NOT_INSTALLED",
                "AI_CLI_NOT_LOGGED_IN",
                "AI_PROVIDER_DISABLED",
                "AI_CLI_TIMEOUT",
                "AI_CLI_BUSY",
                "AI_CLI_FAILED",
                "AI_MODEL_PROVIDER_MISMATCH",
                "INVALID_AI_PROVIDER",
                "ENDPOINT_KEY_REBIND_DENIED",
            ] {
                let error = ApiError {
                    status: 409,
                    code: Some(code.into()),
                    message: "raw".into(),
                };
                let message = user_message(context, &error, "claude-cli");
                assert!(!message.starts_with("FlowAISettings."), "{code}: {message}");
                assert!(!message.contains('{'), "{code}: {message}");
            }
            let other = ApiError {
                status: 503,
                code: Some("PROVIDER_UNAVAILABLE".into()),
                message: "The fixture is unavailable".into(),
            };
            assert_eq!(
                user_message(context, &other, "gemini"),
                "The fixture is unavailable"
            );
            assert!(detail(&other).is_none());
        });
    }
}
