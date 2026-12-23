//! Host network counters that count each byte on the wire once.
//!
//! A packet sent through a VPN tunnel, bridge or `veth` pair crosses several
//! interfaces, and the kernel counts it on every one of them. Host totals
//! therefore come from physical NICs only. A container has no physical NIC, so
//! it uses the interface that carries its default route.
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SYS_CLASS_NET: &str = "/sys/class/net";
/// `ARPHRD_NONE`, the link type of WireGuard and TUN devices.
const ARPHRD_NONE: &str = "65534";

pub(crate) type InterfaceCounters = BTreeMap<String, (u64, u64)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InterfaceKind {
    Physical,
    Tunnel,
    Virtual,
}

impl InterfaceKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Physical => "physical",
            Self::Tunnel => "tunnel",
            Self::Virtual => "virtual",
        }
    }
}

/// Cumulative counters of the interfaces that make up the host totals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostCounters {
    pub(crate) counted: InterfaceCounters,
}

impl HostCounters {
    pub(crate) fn totals(&self) -> (u64, u64) {
        self.counted.values().fold((0, 0), |(rx, tx), counters| {
            (rx.saturating_add(counters.0), tx.saturating_add(counters.1))
        })
    }

    /// Names the counted interfaces. Totals from different sources are not
    /// comparable, so history stores this next to each sample.
    pub(crate) fn source(&self) -> String {
        self.counted
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Bytes moved since `previous`. An interface that just appeared or whose
    /// counter went backwards has no known delta and contributes nothing.
    pub(crate) fn delta_since(&self, previous: &Self) -> (u64, u64) {
        self.counted
            .iter()
            .filter_map(|(name, now)| previous.counted.get(name).map(|before| (now, before)))
            .fold((0, 0), |(rx, tx), (now, before)| {
                (
                    rx.saturating_add(now.0.saturating_sub(before.0)),
                    tx.saturating_add(now.1.saturating_sub(before.1)),
                )
            })
    }
}

pub(crate) fn parse_proc_net_dev(content: &str) -> InterfaceCounters {
    content
        .lines()
        .skip(2)
        .filter_map(|line| {
            let (name, stats) = line.split_once(':')?;
            let name = name.trim();
            if name == "lo" {
                return None;
            }
            // Column 0 is received bytes, column 8 is transmitted bytes.
            let mut columns = stats.split_whitespace();
            let rx = columns.next()?.parse().ok()?;
            let tx = columns.nth(7)?.parse().ok()?;
            Some((name.to_string(), (rx, tx)))
        })
        .collect()
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

fn is_device_backed(sys_class_net: &Path, name: &str) -> bool {
    sys_class_net.join(name).join("device").exists()
}

fn interface_kind_in(sys_class_net: &Path, name: &str) -> InterfaceKind {
    let interface = sys_class_net.join(name);
    if interface.join("device").exists() {
        // A VF behind a synthetic NIC (Hyper-V, virtio failover) is mirrored in
        // its master's counters. Bond slaves are not: a bond has no device.
        let mirrored = fs::read_link(interface.join("master"))
            .ok()
            .and_then(|master| Some(master.file_name()?.to_str()?.to_string()))
            .is_some_and(|master| is_device_backed(sys_class_net, &master));
        return if mirrored {
            InterfaceKind::Virtual
        } else {
            InterfaceKind::Physical
        };
    }
    if read_trimmed(&interface.join("type")).as_deref() == Some(ARPHRD_NONE) {
        InterfaceKind::Tunnel
    } else {
        InterfaceKind::Virtual
    }
}

/// An interface almost never changes kind, but classifying one takes several
/// sysfs lookups, so pollers share the answer for this long.
const KIND_CACHE_TTL: Duration = Duration::from_secs(15);

static KIND_CACHE: KindCache = KindCache::new(KIND_CACHE_TTL);

/// Kinds of the interfaces seen by the last poll. Any change to the set of
/// interfaces discards them, so a new or replaced NIC is classified at once.
struct KindCache {
    ttl: Duration,
    current: Mutex<Option<CachedKinds>>,
}

struct CachedKinds {
    classified_at: Instant,
    /// Sorted, like the keys of [`InterfaceCounters`].
    names: Vec<String>,
    kinds: Arc<[InterfaceKind]>,
}

impl KindCache {
    const fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            current: Mutex::new(None),
        }
    }

    /// The kind of every interface in `all`, in key order.
    fn classify(&self, sys_class_net: &Path, all: &InterfaceCounters) -> Arc<[InterfaceKind]> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = current.as_ref() {
            if cached.classified_at.elapsed() < self.ttl && cached.names.iter().eq(all.keys()) {
                return Arc::clone(&cached.kinds);
            }
        }
        let kinds: Arc<[InterfaceKind]> = classify_in(sys_class_net, all).into();
        *current = Some(CachedKinds {
            classified_at: Instant::now(),
            names: all.keys().cloned().collect(),
            kinds: Arc::clone(&kinds),
        });
        kinds
    }

    /// The cached kind of `name`, or `None` when it has to be looked up.
    fn get(&self, name: &str) -> Option<InterfaceKind> {
        let current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let cached = current
            .as_ref()
            .filter(|cached| cached.classified_at.elapsed() < self.ttl)?;
        let index = cached
            .names
            .binary_search_by(|known| known.as_str().cmp(name))
            .ok()?;
        cached.kinds.get(index).copied()
    }
}

fn classify_in(sys_class_net: &Path, all: &InterfaceCounters) -> Vec<InterfaceKind> {
    all.keys()
        .map(|name| interface_kind_in(sys_class_net, name))
        .collect()
}

pub(crate) fn interface_kind(name: &str) -> InterfaceKind {
    KIND_CACHE
        .get(name)
        .unwrap_or_else(|| interface_kind_in(Path::new(SYS_CLASS_NET), name))
}

/// Interfaces with an active IPv4 or IPv6 default route.
fn default_route_interfaces(ipv4: &str, ipv6: &str) -> BTreeSet<String> {
    const RTF_UP: u32 = 0x1;
    const RTF_REJECT: u32 = 0x200;
    let usable = |flags: &str| {
        u32::from_str_radix(flags, 16)
            .is_ok_and(|flags| flags & RTF_UP != 0 && flags & RTF_REJECT == 0)
    };
    let v4 = ipv4.lines().skip(1).filter_map(|line| {
        // Columns: 0 interface, 1 destination, 3 flags, 7 mask.
        let mut columns = line.split_whitespace();
        let name = columns.next()?;
        let destination = columns.next()?;
        let flags = columns.nth(1)?;
        let mask = columns.nth(3)?;
        (destination == "00000000" && mask == "00000000" && usable(flags)).then_some(name)
    });
    let v6 = ipv6.lines().filter_map(|line| {
        // Columns: 0 destination, 1 prefix length, 8 flags, 9 interface.
        let mut columns = line.split_whitespace();
        let destination = columns.next()?;
        let prefix = columns.next()?;
        let flags = columns.nth(6)?;
        let name = columns.next()?;
        (destination.bytes().all(|digit| digit == b'0') && prefix == "00" && usable(flags))
            .then_some(name)
    });
    v4.chain(v6)
        .filter(|name| *name != "lo")
        .map(str::to_string)
        .collect()
}

fn read_default_routes() -> BTreeSet<String> {
    default_route_interfaces(
        &fs::read_to_string("/proc/net/route").unwrap_or_default(),
        &fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default(),
    )
}

/// Drops every interface that `accept` rejects, unless it rejects all of them.
/// `kinds` is in key order.
fn retain_if_any(
    all: &mut InterfaceCounters,
    kinds: &[InterfaceKind],
    accept: impl Fn(&str, InterfaceKind) -> bool,
) -> bool {
    if !all
        .keys()
        .zip(kinds)
        .any(|(name, kind)| accept(name, *kind))
    {
        return false;
    }
    let mut kinds = kinds.iter();
    all.retain(|name, _| kinds.next().is_some_and(|kind| accept(name, *kind)));
    true
}

/// Picks the interfaces whose counters add up to the host's own traffic.
/// `kinds` is in key order.
fn select_counted<R: Borrow<BTreeSet<String>>>(
    mut all: InterfaceCounters,
    kinds: &[InterfaceKind],
    default_routes: impl FnOnce() -> R,
) -> HostCounters {
    if !retain_if_any(&mut all, kinds, |_, kind| kind == InterfaceKind::Physical) {
        let routes = default_routes();
        let routes = routes.borrow();
        let routed = retain_if_any(&mut all, kinds, |name, kind| {
            kind != InterfaceKind::Tunnel && routes.contains(name)
        });
        if !routed {
            retain_if_any(&mut all, kinds, |_, kind| kind != InterfaceKind::Tunnel);
        }
    }
    HostCounters { counted: all }
}

fn read_host_counters_with<R: Borrow<BTreeSet<String>>>(
    default_routes: impl FnOnce() -> R,
) -> Option<HostCounters> {
    let all = parse_proc_net_dev(&fs::read_to_string("/proc/net/dev").ok()?);
    let kinds = KIND_CACHE.classify(Path::new(SYS_CLASS_NET), &all);
    Some(select_counted(all, &kinds, default_routes))
}

/// `None` when the platform has no `/proc/net/dev`.
pub(crate) fn read_host_counters() -> Option<HostCounters> {
    read_host_counters_with(read_default_routes)
}

/// Negotiated speed of the link that carries the default route, in Mbit/s.
///
/// Virtual NICs usually report no speed. That is unknown, not zero.
fn link_speed_in(
    sys_class_net: &Path,
    default_routes: &BTreeSet<String>,
    counted: &HostCounters,
) -> Option<u64> {
    let speed = |name: &str| {
        read_trimmed(&sys_class_net.join(name).join("speed"))?
            .parse::<i64>()
            .ok()
            .filter(|mbps| *mbps > 0 && *mbps < i64::from(u32::MAX))
            .map(|mbps| mbps as u64)
    };
    default_routes
        .iter()
        .filter_map(|name| speed(name))
        .max()
        .or_else(|| counted.counted.keys().filter_map(|name| speed(name)).max())
}

/// See [`link_speed_in`].
pub fn default_link_speed_mbps() -> Option<u64> {
    let routes = read_default_routes();
    let counted = read_host_counters_with(|| &routes).unwrap_or_default();
    link_speed_in(Path::new(SYS_CLASS_NET), &routes, &counted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROC_NET_DEV: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 9000 1 0 0 0 0 0 0 9000 1 0 0 0 0 0 0
  eth0: 1000 1 0 0 0 0 0 0 5000 1 0 0 0 0 0 0
   wg0:  400 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0
docker0: 300 1 0 0 0 0 0 0  700 1 0 0 0 0 0 0
";

    struct Sysfs(std::path::PathBuf);

    impl Sysfs {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("af-net-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn interface(&self, name: &str, physical: bool, link_type: &str) -> &Self {
            let dir = self.0.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("type"), link_type).unwrap();
            if physical {
                fs::create_dir_all(dir.join("device")).unwrap();
            }
            self
        }

        fn select(&self, content: &str, routes: &[&str]) -> HostCounters {
            let all = parse_proc_net_dev(content);
            let kinds = classify_in(&self.0, &all);
            select_counted(all, &kinds, || -> BTreeSet<String> {
                routes.iter().map(|name| name.to_string()).collect()
            })
        }
    }

    impl Drop for Sysfs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn tunnel_and_bridge_traffic_is_not_added_to_the_physical_nic() {
        let sysfs = Sysfs::new("physical");
        sysfs
            .interface("eth0", true, "1\n")
            .interface("wg0", false, "65534\n")
            .interface("docker0", false, "1\n");
        let counters = sysfs.select(PROC_NET_DEV, &["wg0"]);
        assert_eq!(counters.totals(), (1000, 5000));
        assert_eq!(counters.source(), "eth0");
        assert_eq!(interface_kind_in(&sysfs.0, "wg0"), InterfaceKind::Tunnel);
        assert_eq!(
            interface_kind_in(&sysfs.0, "docker0"),
            InterfaceKind::Virtual
        );
    }

    #[test]
    fn containers_count_the_default_route_and_never_its_tunnel() {
        let sysfs = Sysfs::new("container");
        sysfs
            .interface("eth0", false, "1\n")
            .interface("wg0", false, "65534\n")
            .interface("docker0", false, "1\n");
        assert_eq!(sysfs.select(PROC_NET_DEV, &["eth0"]).source(), "eth0");
        // A full-tunnel VPN owns the default route; its packets still leave by eth0.
        let full_tunnel = sysfs.select(PROC_NET_DEV, &["wg0"]);
        assert_eq!(full_tunnel.source(), "docker0,eth0");
    }

    #[cfg(unix)]
    #[test]
    fn bond_slaves_count_but_a_vf_mirrored_by_its_master_does_not() {
        let sysfs = Sysfs::new("master");
        sysfs
            .interface("bond0", false, "1\n")
            .interface("eth0", true, "1\n")
            .interface("syn0", true, "1\n")
            .interface("vf0", true, "1\n");
        std::os::unix::fs::symlink("../bond0", sysfs.0.join("eth0/master")).unwrap();
        std::os::unix::fs::symlink("../syn0", sysfs.0.join("vf0/master")).unwrap();
        assert_eq!(interface_kind_in(&sysfs.0, "eth0"), InterfaceKind::Physical);
        assert_eq!(interface_kind_in(&sysfs.0, "syn0"), InterfaceKind::Physical);
        assert_eq!(interface_kind_in(&sysfs.0, "vf0"), InterfaceKind::Virtual);
    }

    #[test]
    fn deltas_ignore_new_interfaces_and_counter_resets() {
        let counters = |entries: &[(&str, u64, u64)]| HostCounters {
            counted: entries
                .iter()
                .map(|(name, rx, tx)| (name.to_string(), (*rx, *tx)))
                .collect(),
        };
        let before = counters(&[("eth0", 100, 500)]);
        let after = counters(&[("eth0", 150, 20), ("eth1", 9_000, 9_000)]);
        assert_eq!(after.delta_since(&before), (50, 0));
    }

    #[test]
    fn default_routes_skip_unreachable_and_loopback_entries() {
        let v4 =
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
                  eth0\t00000000\t0100A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
                  eth1\t0000A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";
        let zeros = "0".repeat(32);
        let v6 = format!(
            "{zeros} 00 {zeros} 00 {zeros} 00000400 00000001 00000000 00000003 ens3\n\
             {zeros} 00 {zeros} 00 {zeros} ffffffff 00000001 00000000 00200200 lo\n\
             {zeros} 00 {zeros} 00 {zeros} ffffffff 00000001 00000000 00000200 dead0\n"
        );
        let names: Vec<_> = default_route_interfaces(v4, &v6).into_iter().collect();
        assert_eq!(names, ["ens3", "eth0"]);
    }

    #[test]
    fn link_speed_is_unknown_when_the_driver_reports_none() {
        let sysfs = Sysfs::new("speed");
        sysfs.interface("eth0", true, "1\n");
        let routes = BTreeSet::from(["eth0".to_string()]);
        let read = || link_speed_in(&sysfs.0, &routes, &HostCounters::default());
        assert_eq!(read(), None);
        fs::write(sysfs.0.join("eth0/speed"), "-1\n").unwrap();
        assert_eq!(read(), None);
        fs::write(sysfs.0.join("eth0/speed"), "2500\n").unwrap();
        assert_eq!(read(), Some(2500));
    }

    /// The implementation this module replaced, kept as the reference for the
    /// parity test and the benchmark.
    mod before {
        use super::*;

        pub(super) fn parse_proc_net_dev(content: &str) -> InterfaceCounters {
            content
                .lines()
                .skip(2)
                .filter_map(|line| {
                    let (name, stats) = line.split_once(':')?;
                    let columns: Vec<&str> = stats.split_whitespace().collect();
                    let rx = columns.first()?.parse().ok()?;
                    let tx = columns.get(8)?.parse().ok()?;
                    Some((name.trim().to_string(), (rx, tx)))
                })
                .filter(|(name, _)| name != "lo")
                .collect()
        }

        pub(super) fn default_route_interfaces(ipv4: &str, ipv6: &str) -> BTreeSet<String> {
            let usable = |flags: &str| {
                u32::from_str_radix(flags, 16)
                    .is_ok_and(|flags| flags & 0x1 != 0 && flags & 0x200 == 0)
            };
            let v4 = ipv4.lines().skip(1).filter_map(|line| {
                let columns: Vec<&str> = line.split_whitespace().collect();
                (columns.len() >= 8
                    && columns[1] == "00000000"
                    && columns[7] == "00000000"
                    && usable(columns[3]))
                .then(|| columns[0].to_string())
            });
            let v6 = ipv6.lines().filter_map(|line| {
                let columns: Vec<&str> = line.split_whitespace().collect();
                (columns.len() >= 10
                    && columns[0].bytes().all(|digit| digit == b'0')
                    && columns[1] == "00"
                    && usable(columns[8]))
                .then(|| columns[9].to_string())
            });
            v4.chain(v6).filter(|name| name != "lo").collect()
        }

        fn interface_kind_in(sys_class_net: &Path, name: &str) -> InterfaceKind {
            let interface = sys_class_net.join(name);
            if is_device_backed(sys_class_net, name) {
                let mirrored = fs::read_link(interface.join("master"))
                    .ok()
                    .and_then(|master| Some(master.file_name()?.to_str()?.to_string()))
                    .is_some_and(|master| is_device_backed(sys_class_net, &master));
                return if mirrored {
                    InterfaceKind::Virtual
                } else {
                    InterfaceKind::Physical
                };
            }
            if read_trimmed(&interface.join("type")).as_deref() == Some(ARPHRD_NONE) {
                InterfaceKind::Tunnel
            } else {
                InterfaceKind::Virtual
            }
        }

        pub(super) fn select_counted(
            all: InterfaceCounters,
            sys_class_net: &Path,
            default_routes: impl FnOnce() -> BTreeSet<String>,
        ) -> HostCounters {
            let kinds: BTreeMap<String, InterfaceKind> = all
                .keys()
                .map(|name| (name.clone(), interface_kind_in(sys_class_net, name)))
                .collect();
            let keep = |accept: &dyn Fn(&str, InterfaceKind) -> bool| -> InterfaceCounters {
                all.iter()
                    .filter(|(name, _)| accept(name, kinds[*name]))
                    .map(|(name, counters)| (name.clone(), *counters))
                    .collect()
            };
            let mut counted = keep(&|_, kind| kind == InterfaceKind::Physical);
            if counted.is_empty() {
                let routes = default_routes();
                counted =
                    keep(&|name, kind| kind != InterfaceKind::Tunnel && routes.contains(name));
            }
            if counted.is_empty() {
                counted = keep(&|_, kind| kind != InterfaceKind::Tunnel);
            }
            if counted.is_empty() {
                counted = all;
            }
            HostCounters { counted }
        }
    }

    #[test]
    fn parsers_match_the_previous_implementation_on_odd_input() {
        let header = "Inter-| Receive | Transmit\n face |bytes |bytes\n";
        for body in [
            "",
            "eth0:1 2 3 4 5 6 7 8 9 10\n",
            "  eth0: 1 2 3 4 5 6 7 8 9 10\n",
            "eth0: 1 2 3 4 5 6 7 8\n",
            "eth0: 1 2 3 4 5 6 7 8 9\n",
            "eth0:\n",
            "no separator here\n",
            "eth0: x 2 3 4 5 6 7 8 9\n",
            "eth0: 1 2 3 4 5 6 7 8 -9\n",
            "eth0:1: 1 2 3 4 5 6 7 8 9\n",
            "lo: 1 2 3 4 5 6 7 8 9\n  wg0: 18446744073709551615 0 0 0 0 0 0 0 7 1\n",
            "eth0: 1 0 0 0 0 0 0 0 2\neth0: 3 0 0 0 0 0 0 0 4\n",
        ] {
            let content = format!("{header}{body}");
            assert_eq!(
                parse_proc_net_dev(&content),
                before::parse_proc_net_dev(&content),
                "{body:?}"
            );
        }
        assert_eq!(
            parse_proc_net_dev(PROC_NET_DEV),
            before::parse_proc_net_dev(PROC_NET_DEV)
        );

        let zeros = "0".repeat(32);
        for (v4, v6) in [
            (String::new(), String::new()),
            (
                "h\neth0 00000000 0 0003 0 0 0 00000000\neth1 00000000 0 0003 0 0 0\n".into(),
                format!("{zeros} 00 a b c d e f 00000003 ens3\n{zeros} 00 a b c d e f 00000003\n"),
            ),
            (
                "h\nlo 00000000 0 0003 0 0 0 00000000 9\neth2 00000000 0 zz 0 0 0 00000000\n"
                    .into(),
                format!("{zeros} 40 a b c d e f 00000003 ens4\n1{zeros} 00 a b c d e f 3 ens5\n"),
            ),
        ] {
            assert_eq!(
                default_route_interfaces(&v4, &v6),
                before::default_route_interfaces(&v4, &v6),
                "{v4:?} {v6:?}"
            );
        }
    }

    #[test]
    fn selection_matches_the_previous_implementation_for_every_kind_of_host() {
        let sysfs = Sysfs::new("parity");
        sysfs
            .interface("eth0", true, "1\n")
            .interface("br0", false, "1\n")
            .interface("tun0", false, "65534\n")
            .interface("wg0", false, "65534\n");
        let row = |name: &str| format!("{name}: 5 0 0 0 0 0 0 0 6\n");
        for names in [
            &["eth0", "br0", "tun0"][..],
            &["br0", "tun0"],
            &["br0", "docker0", "wg0"],
            &["tun0", "wg0"],
            &[],
        ] {
            for routes in [&["br0"][..], &["wg0"], &["gone0"], &[]] {
                let content = format!("h\nh\n{}", names.iter().map(|n| row(n)).collect::<String>());
                let expected =
                    before::select_counted(parse_proc_net_dev(&content), &sysfs.0, || {
                        routes.iter().map(|name| name.to_string()).collect()
                    });
                assert_eq!(
                    sysfs.select(&content, routes),
                    expected,
                    "{names:?} {routes:?}"
                );
            }
        }
    }

    #[test]
    fn cached_kinds_are_refreshed_when_interfaces_change_or_the_entry_expires() {
        let sysfs = Sysfs::new("cache");
        sysfs
            .interface("eth0", true, "1\n")
            .interface("tun0", false, "65534\n");
        let counters = |names: &[&str]| -> InterfaceCounters {
            names.iter().map(|n| (n.to_string(), (1, 1))).collect()
        };
        use InterfaceKind::{Physical, Tunnel, Virtual};

        let cache = KindCache::new(Duration::from_secs(3600));
        assert_eq!(cache.get("eth0"), None);
        let two = counters(&["eth0", "tun0"]);
        assert_eq!(*cache.classify(&sysfs.0, &two), [Physical, Tunnel]);
        assert_eq!(cache.get("tun0"), Some(Tunnel));
        assert_eq!(cache.get("wg0"), None);

        // The same interfaces are answered from memory.
        fs::remove_dir_all(sysfs.0.join("eth0/device")).unwrap();
        assert_eq!(*cache.classify(&sysfs.0, &two), [Physical, Tunnel]);
        // A new interface classifies all of them again.
        let three = counters(&["eth0", "tun0", "wg0"]);
        sysfs.interface("wg0", false, "65534\n");
        assert_eq!(*cache.classify(&sysfs.0, &three), [Virtual, Tunnel, Tunnel]);
        // So does a rename that keeps the number of interfaces.
        let renamed = counters(&["eth0", "eth1", "tun0"]);
        sysfs.interface("eth1", true, "1\n");
        assert_eq!(
            *cache.classify(&sysfs.0, &renamed),
            [Virtual, Physical, Tunnel]
        );
        assert_eq!(cache.get("wg0"), None);

        let expired = KindCache::new(Duration::ZERO);
        assert_eq!(*expired.classify(&sysfs.0, &two), [Virtual, Tunnel]);
        assert_eq!(expired.get("eth0"), None);
        fs::create_dir_all(sysfs.0.join("eth0/device")).unwrap();
        assert_eq!(*expired.classify(&sysfs.0, &two), [Physical, Tunnel]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn link_speed_reads_the_live_host_without_failing() {
        // The value depends on the machine; an unknown speed must stay `None`.
        assert_ne!(default_link_speed_mbps(), Some(0));
        assert_eq!(default_link_speed_mbps(), default_link_speed_mbps());
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_2c_host_network_poll() {
        const POLLS: u32 = 500;
        let sysfs = Sysfs::new("bench");
        let mut content = String::from("Inter-|\n face |\n lo: 1 0 0 0 0 0 0 0 1 0 0 0 0 0 0 0\n");
        for index in 0..20 {
            let (name, physical, link_type) = match index {
                0..=1 => (format!("eth{index}"), true, "1\n"),
                2..=3 => (format!("wg{index}"), false, "65534\n"),
                _ => (format!("veth{index:08x}"), false, "1\n"),
            };
            sysfs.interface(&name, physical, link_type);
            content.push_str(&format!(
                "{name}: {} 812345 0 0 0 0 0 12 {} 712345 0 0 0 0 0 0\n",
                9_812_345_678u64 + index,
                4_812_345_678u64 + index
            ));
        }
        let time = |poll: &mut dyn FnMut() -> HostCounters| {
            let mut best = Duration::MAX;
            for _ in 0..5 {
                let started = Instant::now();
                for _ in 0..POLLS {
                    std::hint::black_box(poll());
                }
                best = best.min(started.elapsed());
            }
            best
        };
        let mut old = || {
            before::select_counted(
                before::parse_proc_net_dev(std::hint::black_box(&content)),
                &sysfs.0,
                BTreeSet::new,
            )
        };
        let cache = KindCache::new(KIND_CACHE_TTL);
        let mut new = || {
            let all = parse_proc_net_dev(std::hint::black_box(&content));
            let kinds = cache.classify(&sysfs.0, &all);
            select_counted(all, &kinds, BTreeSet::<String>::new)
        };
        assert_eq!(old(), new());
        let (was, now) = (time(&mut old), time(&mut new));
        println!(
            "bench_2c_host_network_poll ({POLLS} polls, 20 interfaces): BEFORE {was:?}  AFTER {now:?}  speedup {:.1}x",
            was.as_secs_f64() / now.as_secs_f64()
        );
    }
}
