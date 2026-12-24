//! `GET /api/v1/auth/system/topology`: the service graph drawn on the Overview.
//!
//! The dashboard also requests this from paired servers, so an older or newer
//! release may send other keys. Unknown keys are ignored and missing ones default.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemTopology {
    pub nodes: Vec<TopologyNode>,
    pub links: Vec<TopologyLink>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopologyNode {
    /// Display label. Links refer to nodes by this value.
    pub id: String,
    /// Service slug. Absent for nodes that are not a managed service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    /// 1 control plane, 2 storage, 3 gateway, 4 application.
    pub group: i64,
    pub status: String,
    pub details: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopologyLink {
    pub source: String,
    pub target: String,
    pub value: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    fn node(id: &str, service_id: Option<&str>, group: i64, details: &str) -> TopologyNode {
        TopologyNode {
            id: id.into(),
            service_id: service_id.map(Into::into),
            group,
            status: "running".into(),
            details: details.into(),
        }
    }

    #[test]
    fn topology_wire_format_is_unchanged() {
        let topology = SystemTopology {
            nodes: vec![
                node(
                    "Runner Daemon",
                    Some("aetherflow-runner"),
                    1,
                    "Privileged runner socket",
                ),
                node("SQLite WAL", None, 2, "SQLite (WAL mode)"),
            ],
            links: vec![TopologyLink {
                source: "AetherFlow API".into(),
                target: "SQLite WAL".into(),
                value: 1,
            }],
        };
        // The body the handler built with `json!`. The database node has no
        // `service_id` key at all, rather than a null one.
        let expected = json!({
            "nodes": [
                {"id":"Runner Daemon","service_id":"aetherflow-runner","group":1,"status":"running","details":"Privileged runner socket"},
                {"id":"SQLite WAL","group":2,"status":"running","details":"SQLite (WAL mode)"},
            ],
            "links": [{"source":"AetherFlow API","target":"SQLite WAL","value":1}],
        });
        assert_eq!(to_value(&topology).unwrap(), expected);
        assert_eq!(from_value::<SystemTopology>(expected).unwrap(), topology);
        assert_eq!(
            to_value(SystemTopology::default()).unwrap(),
            json!({"nodes":[],"links":[]})
        );
    }

    #[test]
    fn topology_reads_other_releases() {
        // A paired server on another release may lack keys or add new ones.
        let topology: SystemTopology = from_value(json!({
            "nodes": [{"id":"Redis Cache","group":2,"status":"stopped","details":"Disabled","zone":"a"}],
            "generated_at": "2026-11-01",
        }))
        .unwrap();
        assert_eq!(topology.nodes[0].id, "Redis Cache");
        assert_eq!(topology.nodes[0].service_id, None);
        assert!(topology.links.is_empty());
        // A node list of the wrong type is a mismatch, not an empty graph.
        assert!(from_value::<SystemTopology>(json!({"nodes":"none"})).is_err());
    }
}
