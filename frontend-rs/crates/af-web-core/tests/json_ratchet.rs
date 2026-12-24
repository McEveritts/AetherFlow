//! Keeps untyped JSON handling from growing back.
//!
//! The API's bodies are Rust types in `af-models`, shared with the backend, so a renamed field
//! breaks the build. Code that picks fields out of a `serde_json::Value` by name, or that
//! replaces a body it cannot read with defaults, shows a blank page instead. These counts may
//! only go down. Lowering a ceiling after a cleanup is welcome but not required.
use std::{fs, path::Path};

/// `value["key"]`, `.get("key")`, `.pointer(..)` and the `.as_u64()` family.
const RAW_ACCESSOR_CEILING: usize = 1_252;
/// Calls to `decode`, `rows` and `grid_rows` in `tabs/contracts.rs`.
const SILENT_DECODE_CEILING: usize = 55;

const RAW_ACCESSORS: [&str; 8] = [
    ".get(\"",
    ".pointer(",
    ".as_array()",
    ".as_object()",
    ".as_bool()",
    ".as_f64()",
    ".as_i64()",
    ".as_u64()",
];
const SILENT_DECODERS: [&str; 3] = ["decode", "rows", "grid_rows"];

#[test]
fn raw_json_access_does_not_grow() {
    check(
        "raw JSON accessors",
        "RAW_ACCESSOR_CEILING",
        RAW_ACCESSOR_CEILING,
        raw_accessors,
        "Read the body with `get_typed` or `post_typed` and a type from `af-models`.",
    );
}

#[test]
fn silent_decoding_does_not_grow() {
    check(
        "calls that hide a decode failure",
        "SILENT_DECODE_CEILING",
        SILENT_DECODE_CEILING,
        silent_decodes,
        "Use `try_decode` or `try_rows` and show the error.",
    );
}

fn check(what: &str, name: &str, ceiling: usize, count: fn(&str) -> usize, instead: &str) {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for entry in fs::read_dir(&crates).unwrap() {
        collect(&entry.unwrap().path().join("src"), count, &mut files);
    }
    let total: usize = files.iter().map(|(_, count)| count).sum();
    println!("{what}: {total}, at most {ceiling}");
    files.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let largest: String = files
        .iter()
        .take(10)
        .map(|(file, count)| format!("\n  {count:>4}  {file}"))
        .collect();
    assert!(
        total <= ceiling,
        "frontend-rs has {total} {what}, more than the {ceiling} allowed.\n{instead}\n\
         If a new one is right, such as for a third-party payload, raise {name} in {} and say \
         why in the merge request.\nMost are in:{largest}",
        file!(),
    );
}

fn collect(path: &Path, count: fn(&str) -> usize, files: &mut Vec<(String, usize)>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            collect(&entry.unwrap().path(), count, files);
        }
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.ends_with(".rs") || name == "tests.rs" || name.ends_with("_tests.rs") {
        return;
    }
    let found = count(&shipped_code(&fs::read_to_string(path).unwrap()));
    if found > 0 {
        let shown = path.to_string_lossy();
        let shown = shown.split_once("/../").map_or(&*shown, |(_, file)| file);
        files.push((shown.to_owned(), found));
    }
}

/// Drops comment lines and `#[cfg(test)]` items. Relies on rustfmt, which CI enforces, to put an
/// item's closing brace at the item's own indentation.
fn shipped_code(source: &str) -> String {
    let mut shipped = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let text = line.trim_start();
        if text.starts_with("//") {
            continue;
        }
        if text != "#[cfg(test)]" {
            shipped.push_str(line);
            shipped.push('\n');
            continue;
        }
        let indent = &line[..line.len() - text.len()];
        for item in lines.by_ref() {
            let Some(rest) = item.strip_prefix(indent) else {
                continue;
            };
            let own_line = !rest.starts_with([' ', '#', '/']);
            if own_line && (rest.starts_with('}') || rest.ends_with([';', '}'])) {
                break;
            }
        }
    }
    shipped
}

fn raw_accessors(code: &str) -> usize {
    let indexed = code
        .match_indices("[\"")
        .filter(|(at, _)| {
            code[..*at].ends_with(|before: char| {
                before.is_alphanumeric() || matches!(before, '_' | ')' | ']' | '?')
            })
        })
        .count();
    indexed
        + RAW_ACCESSORS
            .iter()
            .map(|accessor| code.matches(accessor).count())
            .sum::<usize>()
}

/// Counts `decode::<T>(`, `contracts::decode(` and `contracts::rows::<T>` passed as a function.
fn silent_decodes(code: &str) -> usize {
    SILENT_DECODERS
        .iter()
        .flat_map(|name| {
            code.match_indices(name)
                .map(|(at, _)| (&code[..at], &code[at + name.len()..]))
        })
        .filter(|(before, after)| {
            let whole_word =
                !before.ends_with(|before: char| before.is_alphanumeric() || before == '_');
            let qualified = before.ends_with("contracts::") && after.starts_with(['(', ')']);
            whole_word && (after.starts_with("::<") || qualified)
        })
        .count()
}

#[test]
fn counts_only_shipped_code() {
    let source = r#"
use super::contracts::{decode, rows};
// let ignored = value["comment"];
fn page(value: &Value, map: &Map) {
    let name = value["name"].as_str();
    let nested = row(value)["a"]["b"].as_u64();
    let names = ["not", "json"];
    let found = map.get("key").and_then(|item| item.as_bool());
    let user = decode::<User>(value);
    let list: Vec<Row> = contracts::rows(value);
    let lists = values.map(contracts::grid_rows::<Row>);
    let shown = try_decode::<User>(value);
    let rows = percent_decode(name);
}
#[cfg(test)]
use std::fmt;
#[cfg(test)]
fn helper(
    value: &Value,
) {
    value["test"].as_bool();
}
#[cfg(test)]
mod checks {
    fn case() {
        decode::<User>(&value["test"]);
    }
}
fn after(value: &Value) -> Option<&Value> {
    value.pointer("/after")
}
"#;
    let code = shipped_code(source);
    assert!(!code.contains("test"), "{code}");
    // name, a, b, as_u64, get, as_bool, pointer
    assert_eq!(raw_accessors(&code), 7);
    // decode, rows, grid_rows
    assert_eq!(silent_decodes(&code), 3);
}
