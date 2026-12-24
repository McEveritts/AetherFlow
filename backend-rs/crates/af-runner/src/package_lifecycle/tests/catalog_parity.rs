//! Every catalog app must be known to the runner layers that keep their own app tables.

use super::super::runtime_targets::candidate_runtime_targets;
use af_models::{Package, PackageAutomation};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

fn catalog() -> Vec<(Package, PackageAutomation)> {
    let packages: Vec<Package> = serde_json::from_str(crate::EMBEDDED_PACKAGES_JSON).unwrap();
    let mut automation: BTreeMap<String, PackageAutomation> =
        serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON).unwrap();
    let catalog: Vec<_> = packages
        .into_iter()
        .map(|package| {
            let automation = automation
                .remove(&package.name)
                .unwrap_or_else(|| panic!("missing automation entry for {}", package.name));
            (package, automation)
        })
        .collect();
    assert!(automation.is_empty(), "automation without a package");
    catalog
}

#[test]
fn every_catalog_app_has_unique_id_port_managed_units_and_runtime_targets() {
    let entries = catalog();
    assert_eq!(
        entries.len(),
        124,
        "expected full 124-app Marketplace catalog"
    );

    let mut seen_ports: HashMap<i32, String> = HashMap::new();
    let mut gaps = Vec::new();
    for (package, automation) in &entries {
        if package.default_port > 0 {
            if let Some(prev) = seen_ports.insert(package.default_port, package.name.clone()) {
                gaps.push(format!(
                    "duplicate default_port {}: {prev} and {}",
                    package.default_port, package.name
                ));
            }
        }

        let targets: HashSet<PathBuf> = candidate_runtime_targets(
            &package.name,
            &automation.sandbox_service_ids,
            &Default::default(),
        )
        .into_iter()
        .map(|(path, _)| path)
        .collect();

        for unit in &automation.sandbox_service_ids {
            let unit = if unit.contains('.') {
                unit.clone()
            } else {
                format!("{unit}.service")
            };
            if !crate::is_managed_runner_systemd_unit(&unit) {
                gaps.push(format!("{}: {unit} not managed", package.name));
            }
            if unit != "apache2.service"
                && !targets.contains(&PathBuf::from(format!("/etc/systemd/system/{unit}")))
            {
                gaps.push(format!(
                    "{}: {unit} missing from candidate_runtime_targets",
                    package.name
                ));
            }
        }

        for word in automation
            .version_command
            .iter()
            .flat_map(|arg| arg.split([' ', '\'', '"', ';', ')', '(']))
            .filter(|word| word.starts_with('/') && word.ends_with(".af-version"))
        {
            if !targets
                .iter()
                .any(|target| std::path::Path::new(word).starts_with(target))
            {
                gaps.push(format!("{}: receipt {word} not snapshotted", package.name));
            }
        }
    }

    // Spot-check timer/oneshot and forward-only snapshot contracts.
    let mopidy_auto = entries
        .iter()
        .find(|(p, _)| p.name == "mopidy")
        .map(|(_, a)| a)
        .expect("mopidy in catalog");
    assert!(
        mopidy_auto
            .sandbox_service_ids
            .iter()
            .any(|u| u == "af-mopidy-scan.timer"),
        "mopidy automation must declare af-mopidy-scan.timer alongside af-mopidy-scan.service"
    );

    let goaccess_targets: HashSet<PathBuf> = candidate_runtime_targets(
        "goaccess",
        &["af-goaccess.service".into()],
        &Default::default(),
    )
    .into_iter()
    .map(|(path, _)| path)
    .collect();
    assert!(goaccess_targets.contains(&PathBuf::from(
        "/etc/systemd/system/af-goaccess-checkpoint.service"
    )));
    assert!(goaccess_targets.contains(&PathBuf::from(
        "/etc/systemd/system/af-goaccess-checkpoint.timer"
    )));

    let gitlab_targets: HashSet<PathBuf> = candidate_runtime_targets(
        "gitlab",
        &["gitlab-runsvdir.service".into()],
        &Default::default(),
    )
    .into_iter()
    .map(|(path, _)| path)
    .collect();
    assert!(gitlab_targets.contains(&PathBuf::from("/var/lib/gitlab")));
    for forbidden in ["/opt/gitlab", "/etc/gitlab", "/var/opt/gitlab"] {
        assert!(
            !gitlab_targets.contains(&PathBuf::from(forbidden)),
            "gitlab must not snapshot forward-only path {forbidden}"
        );
    }

    assert!(gaps.is_empty(), "{gaps:#?}");
}
