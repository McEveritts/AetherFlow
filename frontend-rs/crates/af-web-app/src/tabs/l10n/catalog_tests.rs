//! Keep lazy-loaded locale catalogs interchangeable with the English fallback.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const CATALOGS: [(&str, &str); 6] = [
    (
        "en",
        include_str!("../../../../af-web-core/catalogs/en.json"),
    ),
    (
        "de",
        include_str!("../../../../af-web-core/catalogs/de.json"),
    ),
    (
        "dk",
        include_str!("../../../../af-web-core/catalogs/dk.json"),
    ),
    (
        "es",
        include_str!("../../../../af-web-core/catalogs/es.json"),
    ),
    (
        "fr",
        include_str!("../../../../af-web-core/catalogs/fr.json"),
    ),
    (
        "zh",
        include_str!("../../../../af-web-core/catalogs/zh.json"),
    ),
];

fn leaves(value: &Value, prefix: &str, output: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                let key = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                leaves(value, &key, output);
            }
        }
        Value::String(value) => {
            output.insert(prefix.to_owned(), value.clone());
        }
        _ => panic!("catalog leaf must be a string: {prefix}"),
    }
}

fn placeholders(value: &str) -> BTreeSet<&str> {
    value
        .split('{')
        .skip(1)
        .map(|part| {
            part.split_once('}')
                .expect("unclosed translation placeholder")
                .0
        })
        .collect()
}

#[test]
fn all_catalogs_have_matching_keys_placeholders_and_translated_nonempty_values() {
    // Actual international names, never sentences or generic UI terminology.
    let brand_names = [
        "Anthropic Claude",
        "Google Gemini",
        "LM Studio",
        "ntfy (webhook)",
        "Tailscale Mesh VPN",
        "WireGuard (wg0) VPN",
    ];
    // Unit-symbol column headers kept identical on purpose (Dashboard UI v2 r5/follow-up:
    // the processes and live-telemetry "CPU %" header is the same short label in de/dk/es/fr/zh).
    let symbol_label_keys = [("CPU %", "CPU %")];
    let mut english = BTreeMap::new();
    for (locale, json) in CATALOGS {
        let mut translated = BTreeMap::new();
        leaves(
            &serde_json::from_str::<Value>(json).unwrap(),
            "",
            &mut translated,
        );
        if locale == "en" {
            english = translated.clone();
        }
        assert_eq!(
            translated.keys().collect::<Vec<_>>(),
            english.keys().collect::<Vec<_>>(),
            "key parity: {locale}"
        );
        for (key, value) in translated {
            assert!(!value.trim().is_empty(), "empty value: {locale}/{key}");
            assert_eq!(
                placeholders(&value),
                placeholders(&english[&key]),
                "placeholder parity: {locale}/{key}"
            );
            assert!(
                locale == "en"
                    || value != english[&key]
                    || value.split_whitespace().count() < 2
                    || brand_names.contains(&value.as_str())
                    || symbol_label_keys.contains(&(key.as_str(), value.as_str())),
                "untranslated English phrase: {locale}/{key}: {value}"
            );
        }
    }
}
