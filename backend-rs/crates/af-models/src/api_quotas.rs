//! JSON bodies of the storage quota API, shared by the server and the dashboard.
//!
//! Every release since v4.0.0 has sent the list, the account and its two byte
//! counts, so those are required: a response without them is an error the page
//! shows, not a row of zeros. Everything else may be missing, and unknown
//! fields are ignored, because the dashboard also reads other AetherFlow
//! servers that run older or newer releases.

use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};

/// One account's quota. `GET /api/v1/auth/user/quota` returns it bare.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserQuota {
    pub user_id: i64,
    pub username: String,
    /// The hard limit. Zero means that the account has none.
    pub quota_bytes: i64,
    pub used_bytes: i64,
    #[serde(default)]
    pub available_bytes: i64,
    #[serde(default)]
    pub usage_pct: f64,
    #[serde(default)]
    pub configured: bool,
    /// Free text from the database, in lower case. Usually `active`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
    #[serde(rename = "usedGB", default)]
    pub used_gb: f64,
    #[serde(rename = "totalGB", default)]
    pub total_gb: f64,
    #[serde(default)]
    pub percentage: f64,
    /// The Quotas page has a column for this, but no release sends it: the
    /// runner always sets the soft limit equal to the hard limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_limit_bytes: Option<i64>,
    /// Same as `soft_limit_bytes`: shown when present, sent by no release yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_status: Option<String>,
}

/// `GET /api/v1/admin/quotas`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaList {
    pub quotas: Vec<UserQuota>,
}

/// `PUT /api/v1/admin/quotas/{id}` and `POST /api/v1/admin/quotas/{id}/refresh`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaOperationResponse {
    #[serde(default)]
    pub message: String,
    pub quota: UserQuota,
}

/// Body of `PUT /api/v1/admin/quotas/{id}`. One of the two sizes is needed.
///
/// The server has always treated a size of the wrong JSON type as missing and
/// answered with its own message, so these fields do the same.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateQuotaRequest {
    #[serde(
        default,
        deserialize_with = "or_missing",
        skip_serializing_if = "Option::is_none"
    )]
    pub quota_bytes: Option<serde_json::Number>,
    /// A size with a unit, such as `500 GB`. Used when `quota_bytes` is absent.
    #[serde(
        default,
        deserialize_with = "or_missing",
        skip_serializing_if = "Option::is_none"
    )]
    pub quota: Option<String>,
    /// Sent by the dashboard. The server stores `manual` whatever it says.
    #[serde(
        default,
        deserialize_with = "or_missing",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<String>,
}

fn or_missing<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fields_other_releases_may_lack_are_optional_and_unknown_ones_are_ignored() {
        let list: QuotaList = serde_json::from_value(json!({
            "quotas": [{
                "user_id": 3, "username": "tenant", "quota_bytes": 100, "used_bytes": 10,
                "from_a_newer_release": {"nested": true},
            }],
            "next_page": null,
        }))
        .unwrap();
        assert_eq!(
            list.quotas,
            [UserQuota {
                user_id: 3,
                username: "tenant".into(),
                quota_bytes: 100,
                used_bytes: 10,
                ..Default::default()
            }]
        );
    }

    #[test]
    fn a_response_without_its_core_fields_is_an_error_rather_than_zeros() {
        assert!(serde_json::from_value::<QuotaList>(json!({"items": []})).is_err());
        let whole = json!({"user_id": 3, "username": "t", "quota_bytes": 100, "used_bytes": 10});
        assert!(serde_json::from_value::<UserQuota>(whole.clone()).is_ok());
        for field in ["user_id", "username", "quota_bytes", "used_bytes"] {
            let mut partial = whole.clone();
            partial.as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<UserQuota>(partial).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn a_quota_request_reads_a_wrongly_typed_size_as_missing() {
        let request: UpdateQuotaRequest =
            serde_json::from_value(json!({"quota_bytes": "10", "quota": 5, "source": null}))
                .unwrap();
        assert_eq!(request, UpdateQuotaRequest::default());
        let request: UpdateQuotaRequest =
            serde_json::from_value(json!({"quota_bytes": u64::MAX, "quota": "5 GB"})).unwrap();
        assert_eq!(request.quota_bytes, Some(u64::MAX.into()));
        assert_eq!(request.quota.as_deref(), Some("5 GB"));
    }

    #[test]
    fn the_dashboard_sends_the_body_it_always_sent() {
        let request = UpdateQuotaRequest {
            quota_bytes: Some(i64::MAX.into()),
            source: Some("manual".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            json!({"quota_bytes": i64::MAX, "source": "manual"})
        );
    }
}
