use super::*;
use serde_json::{from_value, json, to_value};

#[test]
fn system_metrics_keep_the_wire_format_of_the_untyped_maps() {
    let metrics = SystemMetrics {
        cpu_usage: 18.2,
        per_core_cpu: vec![18.2],
        cpu_freq_mhz: 3400.0,
        disk_space: DiskSpace {
            total: 100.0,
            used: 40.0,
            free: 60.0,
        },
        disks: vec![DiskPartition {
            mount_point: "/".into(),
            device: "/dev/sda1".into(),
            fs_type: "ext4".into(),
            total_gb: 100.0,
            used_gb: 40.0,
            free_gb: 60.0,
            used_pct: 40.0,
        }],
        disk_io: DiskIoRates {
            read_bytes_sec: 1.5,
            write_bytes_sec: 2.5,
        },
        services: HashMap::new(),
        memory: MemoryUsage {
            total: 64.0,
            used: 12.0,
        },
        swap: MemoryUsage::default(),
        network: NetworkMetrics {
            interfaces: vec![NetworkInterfaceMetric {
                name: "eth0".into(),
                kind: Some("physical".into()),
                counted: Some(true),
                rx_bps: Some(10.0),
                tx_bps: None,
            }],
            down: "10 B/s".into(),
            up: "0 B/s".into(),
            counter_source: "eth0".into(),
            active_connections: 7,
        },
        total_net_bytes: NetworkByteTotals { rx: 1000, tx: 2000 },
        uptime: "1d 2h 3m".into(),
        load_average: vec![0.1, 0.2, 0.3],
        processes: vec![ProcessInfo {
            pid: 1,
            name: "init".into(),
            cpu: 0.0,
            mem: 0.1,
        }],
        gpus: Vec::new(),
    };
    let before = json!({
        "cpu_usage": 18.2, "per_core_cpu": [18.2], "cpu_freq_mhz": 3400.0,
        "disk_space": {"total": 100.0, "used": 40.0, "free": 60.0},
        "disks": [{"mount_point": "/", "device": "/dev/sda1", "fs_type": "ext4",
            "total_gb": 100.0, "used_gb": 40.0, "free_gb": 60.0, "used_pct": 40.0}],
        "disk_io": {"read_bytes_sec": 1.5, "write_bytes_sec": 2.5},
        "services": {},
        "memory": {"total": 64.0, "used": 12.0}, "swap": {"total": 0.0, "used": 0.0},
        "network": {
            "interfaces": [{"name": "eth0", "kind": "physical", "counted": true,
                "rx_bps": 10.0, "tx_bps": null}],
            "down": "10 B/s", "up": "0 B/s", "counter_source": "eth0", "active_connections": 7,
        },
        "total_net_bytes": {"rx": 1000, "tx": 2000},
        "uptime": "1d 2h 3m", "load_average": [0.1, 0.2, 0.3],
        "processes": [{"pid": 1, "name": "init", "cpu": 0.0, "mem": 0.1}],
    });
    assert_eq!(to_value(&metrics).unwrap(), before);
    assert_eq!(from_value::<SystemMetrics>(before).unwrap(), metrics);
}

#[test]
fn metrics_and_hardware_read_other_releases() {
    // Release 4.1.0 sent neither the interface kind nor the counter source.
    let metrics: SystemMetrics = from_value(json!({
        "cpu_usage": 3.0,
        "network": {"interfaces": [{"name": "eth0", "rx_bps": 1.0, "tx_bps": 2.0}], "down": "1 B/s"},
        "future": true,
    }))
    .unwrap();
    assert_eq!(metrics.network.interfaces[0].counted, None);
    assert_eq!(metrics.memory.used_pct(), None);
    let hardware: HardwareReport =
        from_value(json!({"cpu": {"model": "Test CPU"}, "memory": {"total_bytes": 1024}})).unwrap();
    assert_eq!(hardware.cpu.unwrap().model, "Test CPU");
    assert_eq!(hardware.memory.unwrap().total_bytes, 1024);
    // A changed type is a mismatch, not a missing value.
    assert!(from_value::<SystemMetrics>(json!({"cpu_usage": "3%"})).is_err());
}

#[test]
fn unknown_measurement_states_do_not_fail_the_report() {
    for (state, name) in [
        (MeasurementStatus::Starting, "starting"),
        (MeasurementStatus::Active, "active"),
        (MeasurementStatus::Unsupported, "unsupported"),
        (MeasurementStatus::Unavailable, "unavailable"),
        (MeasurementStatus::Disabled, "disabled"),
    ] {
        assert_eq!(to_value(state).unwrap(), name);
        assert_eq!(from_value::<MeasurementStatus>(json!(name)).unwrap(), state);
    }
    let report: AppNetworkReport =
        from_value(json!({"days": 7, "status": "paused", "apps": []})).unwrap();
    assert_eq!(report.status, MeasurementStatus::Unknown);
}

#[test]
fn history_traffic_and_predictions_keep_their_wire_format() {
    assert_eq!(
        to_value(MetricsHistoryRow {
            id: 7,
            timestamp: "2026-12-01 10:00:00".into(),
            recorded_at: "2026-12-01 10:00:00".into(),
            cpu_avg: 12.5,
            cpu_usage: 12.5,
            mem_used_gb: 4.0,
            mem_total_gb: 16.0,
            disk_read_bps: 1.0,
            disk_write_bps: 2.0,
            net_rx_bytes: 3,
            net_tx_bytes: 4,
            load_avg_1: 0.5,
            load_1m: 0.5,
            active_conns: 9,
        })
        .unwrap(),
        json!({
            "id": 7, "timestamp": "2026-12-01 10:00:00", "recorded_at": "2026-12-01 10:00:00",
            "cpu_avg": 12.5, "cpu_usage": 12.5, "mem_used_gb": 4.0, "mem_total_gb": 16.0,
            "disk_read_bps": 1.0, "disk_write_bps": 2.0, "net_rx_bytes": 3, "net_tx_bytes": 4,
            "load_avg_1": 0.5, "load_1m": 0.5, "active_conns": 9,
        })
    );
    assert_eq!(
        to_value(AppNetworkReport {
            days: 30,
            status: MeasurementStatus::Active,
            measured_since: None,
            apps: vec![AppNetworkTraffic {
                id: "sonarr".into(),
                name: "Sonarr".into(),
                rx_bytes: 1,
                tx_bytes: 2,
                rx_bytes_sec: Some(3.5),
                tx_bytes_sec: None,
            }],
        })
        .unwrap(),
        json!({
            "days": 30, "status": "active", "measured_since": null,
            "apps": [{
                "id": "sonarr", "name": "Sonarr", "rx_bytes": 1, "tx_bytes": 2,
                "rx_bytes_sec": 3.5, "tx_bytes_sec": null,
            }],
        })
    );
    assert_eq!(
        to_value(ResourcePredictions {
            trend_summary: "Steady".into(),
            cpu_trend: "stable".into(),
            memory_trend: "increasing".into(),
            disk_trend: "stable".into(),
            disk_io_trend: "decreasing".into(),
            network_trend: "stable".into(),
            days_until_disk_full: 40,
            anomalies: Vec::new(),
            warnings: vec!["Busy".into()],
            recommendations: Vec::new(),
            predicted_bottleneck: "memory".into(),
            confidence_score: Some(0.8),
            generated_at: "2026-12-01T10:00:00Z".into(),
        })
        .unwrap(),
        json!({
            "trend_summary": "Steady", "cpu_trend": "stable", "memory_trend": "increasing",
            "disk_trend": "stable", "disk_io_trend": "decreasing", "network_trend": "stable",
            "days_until_disk_full": 40, "anomalies": [], "warnings": ["Busy"],
            "recommendations": [], "predicted_bottleneck": "memory", "confidence_score": 0.8,
            "generated_at": "2026-12-01T10:00:00Z",
        })
    );
}

#[test]
fn a_prediction_without_a_confidence_score_is_not_read_as_zero() {
    // Release 4.1.0 and earlier pass on what the AI answered, with fields missing.
    let partial: ResourcePredictions = from_value(json!({"trend_summary": "Steady"})).unwrap();
    assert_eq!(partial.confidence_score, None);
}
