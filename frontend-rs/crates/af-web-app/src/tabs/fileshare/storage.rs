//! Measured host storage capacity with an observed-file fallback.
use af_web_core::models::{DiskPartition, DiskSpace, SystemMetrics};
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StorageUsage {
    pub(super) used_bytes: u64,
    pub(super) total_bytes: Option<u64>,
    pub(super) source: Option<String>,
}
impl StorageUsage {
    pub(super) fn percent(&self) -> Option<f64> {
        self.total_bytes
            .filter(|total| *total > 0)
            .map(|total| (self.used_bytes as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
    }
}
pub(super) fn host_storage(metrics: &SystemMetrics, observed_file_bytes: u64) -> StorageUsage {
    // A partition without a capacity has not been measured.
    let measured = |disk: &&DiskPartition| {
        disk.total_gb.is_finite()
            && disk.total_gb > 0.0
            && disk.used_gb.is_finite()
            && disk.used_gb >= 0.0
    };
    let partitions = || metrics.disks.iter().filter(measured);
    let partition = partitions()
        .find(|disk| disk.mount_point == "/")
        .or_else(|| partitions().max_by(|a, b| a.total_gb.total_cmp(&b.total_gb)));
    let from_gib = |number: f64| (number * 1_073_741_824.0) as u64;
    if let Some(disk) = partition {
        return StorageUsage {
            used_bytes: from_gib(disk.used_gb),
            total_bytes: Some(from_gib(disk.total_gb)),
            source: Some(disk.mount_point.clone()),
        };
    }
    // disk_space counters are GiB, matching the host's total_gb/used_gb.
    let DiskSpace { total, used, .. } = metrics.disk_space;
    if total > 0.0 && used >= 0.0 {
        return StorageUsage {
            used_bytes: from_gib(used),
            total_bytes: Some(from_gib(total)),
            source: None,
        };
    }
    StorageUsage {
        used_bytes: observed_file_bytes,
        total_bytes: None,
        source: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_comes_from_the_root_disk_then_the_totals_then_the_files() {
        let disk = |mount: &str, total_gb: f64| DiskPartition {
            mount_point: mount.into(),
            total_gb,
            used_gb: 1.0,
            ..Default::default()
        };
        let mut metrics = SystemMetrics {
            disks: vec![disk("/data", 8.0), disk("/", 2.0), disk("/unmeasured", 0.0)],
            disk_space: DiskSpace {
                total: 10.0,
                used: 5.0,
                free: 5.0,
            },
            ..Default::default()
        };
        let root = host_storage(&metrics, 7);
        assert_eq!(root.source.as_deref(), Some("/"));
        assert_eq!(
            (root.total_bytes, root.percent()),
            (Some(2 << 30), Some(50.0))
        );

        metrics.disks.retain(|disk| disk.mount_point != "/");
        assert_eq!(host_storage(&metrics, 7).source.as_deref(), Some("/data"));

        metrics.disks.clear();
        let totals = host_storage(&metrics, 7);
        assert_eq!((totals.total_bytes, totals.source), (Some(10 << 30), None));

        let files = host_storage(&SystemMetrics::default(), 7);
        assert_eq!((files.used_bytes, files.total_bytes), (7, None));
    }
}
