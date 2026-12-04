use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const DESIGN_DOC_REF: &str = "docs/design-system.md";

fn frontend_rs_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("frontend-rs root")
        .to_path_buf()
}

fn read_input_css() -> String {
    let path = frontend_rs_root().join("styles/input.css");
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

/// Strips CSS `/* ... */` block comments while preserving newlines so line numbers
/// remain exact for diagnostics, and respecting single/double quoted strings.
fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();
    let mut in_string: Option<char> = None;

    while let Some(ch) = chars.next() {
        if let Some(quote) = in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
                continue;
            }
            if ch == quote {
                in_string = None;
            }
            continue;
        }

        if ch == '"' || ch == '\'' {
            in_string = Some(ch);
            out.push(ch);
            continue;
        }

        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            out.push(' ');
            out.push(' ');
            while let Some(c) = chars.next() {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    out.push(' ');
                    out.push(' ');
                    break;
                }
                if c == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            continue;
        }

        out.push(ch);
    }

    out
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn all_template_rs_files() -> Vec<(String, PathBuf)> {
    let root = frontend_rs_root();
    let mut paths = Vec::new();
    collect_rs_files(&root.join("crates/af-web-ui/src"), &mut paths);
    collect_rs_files(&root.join("crates/af-web-app/src"), &mut paths);
    let mut normalized: Vec<(String, PathBuf)> = paths
        .into_iter()
        .map(|path| {
            let rel = path
                .strip_prefix(&root)
                .expect("relative to frontend-rs")
                .to_string_lossy()
                .replace('\\', "/");
            (rel, path)
        })
        .collect();
    normalized.sort_by(|a, b| a.0.cmp(&b.0));
    normalized
}

fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_string = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if paren_depth == 0 && bracket_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn extract_block_bodies(css: &str, target_selector: &str) -> Vec<String> {
    let mut bodies = Vec::new();
    let mut depth: usize = 0;
    let mut header = String::new();
    let mut current_body = String::new();
    let mut capturing = false;
    let mut capture_depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    for ch in css.chars() {
        if let Some(quote) = in_string {
            if capturing {
                current_body.push(ch);
            } else if depth == 0 {
                header.push(ch);
            }
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }

        if ch == '"' || ch == '\'' {
            in_string = Some(ch);
            if capturing {
                current_body.push(ch);
            } else if depth == 0 {
                header.push(ch);
            }
            continue;
        }

        match ch {
            '{' => {
                depth += 1;
                if depth == 1 {
                    let normalized = header.split_whitespace().collect::<Vec<_>>().join(" ");
                    let matches = split_top_level_commas(&normalized)
                        .into_iter()
                        .any(|sel| sel.trim() == target_selector);
                    if matches {
                        capturing = true;
                        capture_depth = depth;
                        current_body.clear();
                    }
                    header.clear();
                } else if capturing {
                    current_body.push(ch);
                }
            }
            '}' => {
                if capturing && depth == capture_depth {
                    bodies.push(std::mem::take(&mut current_body));
                    capturing = false;
                } else if capturing {
                    current_body.push(ch);
                }
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    header.clear();
                }
            }
            ';' => {
                if capturing {
                    current_body.push(ch);
                } else if depth == 0 {
                    header.clear();
                }
            }
            _ => {
                if capturing {
                    current_body.push(ch);
                } else if depth == 0 {
                    header.push(ch);
                }
            }
        }
    }

    bodies
}

fn extract_af_tokens(block_body: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    for raw_decl in block_body.split(';') {
        let decl = raw_decl.trim();
        if let Some((name, _value)) = decl.split_once(':') {
            let prop = name.trim();
            if prop.starts_with("--af-")
                && prop
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            {
                tokens.insert(prop.to_string());
            }
        }
    }
    tokens
}

fn selector_starts_with_class(selector: &str, class_name: &str) -> bool {
    if let Some(rest) = selector.strip_prefix(class_name) {
        rest.is_empty()
            || rest.starts_with(':')
            || rest.starts_with('.')
            || rest.starts_with('[')
            || rest.starts_with(' ')
            || rest.starts_with('>')
            || rest.starts_with('+')
            || rest.starts_with('~')
    } else {
        false
    }
}

fn line_has_token_boundary(line: &str, needle: &str) -> bool {
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(offset) = line[start..].find(needle) {
        let idx = start + offset;
        let end = idx + needle.len();
        let prev_ok = idx == 0 || !is_css_ident_char(bytes[idx - 1]);
        let next_ok = end == bytes.len() || !is_css_ident_char(bytes[end]);
        if prev_ok && next_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_css_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

#[test]
fn css_forbids_glass_and_legacy_atmosphere_rules() {
    let raw_css = read_input_css();
    let css = strip_css_comments(&raw_css);
    let mut violations = Vec::new();

    let forbidden_patterns: &[(&str, &str, &str)] = &[
        (
            "no-backdrop-filter",
            "backdrop-filter",
            "Use opaque semantic surfaces (--af-surface-overlay, --af-bg-chrome)",
        ),
        (
            "no-webkit-backdrop-filter",
            "-webkit-backdrop-filter",
            "Use opaque semantic surfaces (--af-surface-overlay, --af-bg-chrome)",
        ),
        (
            "no-mask-composite-rim",
            "mask-composite",
            "Use a hairline (--af-border-hairline) or an overlay border (--af-border-overlay)",
        ),
        (
            "no-webkit-mask-composite-rim",
            "-webkit-mask-composite",
            "Use a hairline (--af-border-hairline) or an overlay border (--af-border-overlay)",
        ),
        (
            "no-chromatic-tokens",
            "--obs-chromatic-",
            "Use the semantic hairline and overlay tokens (--af-border-hairline, --af-surface-overlay)",
        ),
        (
            "no-specular-tokens",
            "--obs-specular-",
            "Use the semantic border tokens (--af-border-hairline, --af-border-control)",
        ),
        (
            "no-card-lift-token",
            "--obs-card-lift",
            "Page content never lifts; a clickable choice is an .af-option",
        ),
        (
            "no-card-lift-attr",
            "data-card-lift",
            "Card hover lift is retired; remove data-card-lift selectors",
        ),
        (
            "no-aurora-opacity-attr",
            "data-aurora-opacity",
            "Legacy aurora background is retired; use flat --af-bg-canvas",
        ),
        (
            "no-aurora-animation-attr",
            "data-aurora-animation",
            "Legacy aurora animation is retired; use flat --af-bg-canvas",
        ),
        (
            "no-grain-attr",
            "data-grain",
            "Legacy tactile grain overlay is retired; use flat --af-bg-canvas",
        ),
        (
            "no-aurora-keyframes",
            "obs-aurora-shift",
            "Legacy aurora animation is retired; delete obs-aurora-shift keyframes",
        ),
        (
            "no-fractal-noise",
            "fractalNoise",
            "Legacy SVG noise overlay is retired; use solid --af-bg-canvas",
        ),
        (
            "no-primary-hover-scale",
            "scale3d(1.025",
            "Use flat fill hover (--af-accent-bg-hover) on .af-btn-primary without scale transforms",
        ),
        (
            "no-legacy-light-class-selector",
            ".light ",
            "Scope all light-theme overrides exclusively to html[data-theme=\"light\"]",
        ),
        (
            "no-legacy-html-light-selector",
            "html.light",
            "Scope all light-theme overrides exclusively to html[data-theme=\"light\"]",
        ),
        (
            "no-raw-white-hairline-06",
            "rgba(255, 255, 255, 0.06)",
            "Use var(--af-border-hairline) instead of hardcoded dark-only white hairlines",
        ),
        (
            "no-raw-white-hairline-07",
            "rgba(255, 255, 255, 0.07)",
            "Use var(--af-border-hairline) instead of hardcoded dark-only white hairlines",
        ),
        (
            "no-raw-white-hairline-06-compact",
            "rgba(255,255,255,0.06)",
            "Use var(--af-border-hairline) instead of hardcoded dark-only white hairlines",
        ),
        (
            "no-raw-white-hairline-07-compact",
            "rgba(255,255,255,0.07)",
            "Use var(--af-border-hairline) instead of hardcoded dark-only white hairlines",
        ),
        (
            "no-dead-obsidian-classes",
            ".glass-panel",
            "Use an overlay (.af-popover / .af-modal) or an .af-section on the canvas",
        ),
        (
            "no-dead-obsidian-classes",
            ".glass-hero",
            "Use .af-section or .af-canvas-section",
        ),
        (
            "no-dead-obsidian-classes",
            ".obs-sidebar-surface",
            "Use opaque .af-sidebar chrome",
        ),
        (
            "no-dead-obsidian-classes",
            ".obs-metric-strip",
            "Use .af-hairline-grid",
        ),
        (
            "no-dead-obsidian-classes",
            ".obs-vitals-grid",
            "Use .af-hairline-grid",
        ),
        (
            "no-dead-nextjs-root",
            "#__next",
            "Next.js root selector is obsolete in the Rust WASM SPA",
        ),
        (
            "no-dead-prototype-scroller",
            ".prototype-scroller",
            "Use .obs-scroller",
        ),
        (
            "no-legacy-glass-card",
            ".glass-card",
            "Use .af-section, .af-tile or .af-row",
        ),
        (
            "no-legacy-glass-button-primary",
            ".glass-button-primary",
            "Use flat .af-btn-primary",
        ),
        (
            "no-legacy-glass-button",
            ".glass-button",
            "Use flat .af-btn (with optional data-tone)",
        ),
        (
            "no-legacy-glass-input",
            ".glass-input",
            "Use flat .af-input",
        ),
        (
            "no-legacy-obs-tab-pill",
            ".obs-tab-pill",
            "Use flat .af-tab / .af-tab-active",
        ),
        (
            "no-legacy-obs-telemetry-surface",
            ".obs-telemetry-surface",
            "Use .af-canvas-section",
        ),
    ];

    for (idx, line) in css.lines().enumerate() {
        let line_no = idx + 1;
        for &(rule, pattern, replacement) in forbidden_patterns {
            if line.contains(pattern) {
                violations.push(format!(
                    "[{rule}] frontend-rs/styles/input.css:{line_no} matched `{pattern}` — {replacement} (see {DESIGN_DOC_REF})"
                ));
            }
        }
    }

    // Verify canonical flat component classes are declared inside `@layer components`
    // and never declared as unlayered base component rules outside `@layer components`.
    let required_layered_classes = [
        ".af-section",
        ".af-tile",
        ".af-row",
        ".af-option",
        ".af-code",
        ".af-notice",
        ".af-tab",
        ".af-status",
        ".af-tag",
        ".af-menu",
        ".af-btn",
        ".af-input",
        ".af-canvas-section",
        ".af-modal",
    ];
    let mut found_in_layer: BTreeSet<&str> = BTreeSet::new();
    let mut depth: usize = 0;
    let mut layer_components_depth: Option<usize> = None;
    let mut header = String::new();
    let mut header_start_line: usize = 1;
    let mut line_no: usize = 1;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    for ch in css.chars() {
        if ch == '\n' {
            line_no += 1;
        }
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_string = Some(ch);
            continue;
        }

        match ch {
            '{' => {
                depth += 1;
                let normalized = header.split_whitespace().collect::<Vec<_>>().join(" ");
                if normalized == "@layer components" && layer_components_depth.is_none() {
                    layer_components_depth = Some(depth);
                } else if !normalized.starts_with('@') {
                    let inside_components = layer_components_depth.is_some();
                    for sel in split_top_level_commas(&normalized)
                        .into_iter()
                        .map(str::trim)
                    {
                        for &cls in &required_layered_classes {
                            if selector_starts_with_class(sel, cls) {
                                if inside_components {
                                    found_in_layer.insert(cls);
                                } else {
                                    violations.push(format!(
                                        "[unlayered-component-rule] frontend-rs/styles/input.css:{header_start_line} declares `{sel}` outside `@layer components` — move base `{cls}` rules into `@layer components` so Tailwind utilities compose cleanly (see {DESIGN_DOC_REF})"
                                    ));
                                }
                            }
                        }
                    }
                }
                header.clear();
            }
            '}' => {
                if layer_components_depth == Some(depth) {
                    layer_components_depth = None;
                }
                depth = depth.saturating_sub(1);
                header.clear();
            }
            ';' => {
                header.clear();
            }
            _ => {
                if header.trim().is_empty() && !ch.is_whitespace() {
                    header_start_line = line_no;
                }
                header.push(ch);
            }
        }
    }

    for &cls in &required_layered_classes {
        if !found_in_layer.contains(cls) {
            violations.push(format!(
                "[missing-layered-component] frontend-rs/styles/input.css is missing `{cls}` inside `@layer components` — define `{cls}` inside `@layer components` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Flat design CSS contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn semantic_tokens_have_complete_dark_light_parity() {
    let css = strip_css_comments(&read_input_css());

    let root_bodies = extract_block_bodies(&css, ":root");
    let light_bodies = extract_block_bodies(&css, r#"html[data-theme="light"]"#);

    assert!(
        !root_bodies.is_empty(),
        "[semantic-token-dark-light-parity] frontend-rs/styles/input.css is missing a `:root` semantic token block (see {DESIGN_DOC_REF})"
    );
    assert_eq!(
        light_bodies.len(),
        1,
        "[semantic-token-dark-light-parity] frontend-rs/styles/input.css must define exactly one `html[data-theme=\"light\"]` semantic token block, found {} (see {DESIGN_DOC_REF})",
        light_bodies.len()
    );

    let mut dark_tokens = BTreeSet::new();
    for body in &root_bodies {
        dark_tokens.extend(extract_af_tokens(body));
    }
    let mut light_tokens = BTreeSet::new();
    for body in &light_bodies {
        light_tokens.extend(extract_af_tokens(body));
    }

    assert!(
        dark_tokens.len() >= 46,
        "[semantic-token-dark-light-parity] `:root` defines only {} `--af-*` tokens; expected all >= 46 Section A semantic tokens (see {DESIGN_DOC_REF})",
        dark_tokens.len()
    );

    let missing_in_light: Vec<&String> = dark_tokens.difference(&light_tokens).collect();
    let missing_in_dark: Vec<&String> = light_tokens.difference(&dark_tokens).collect();

    let mut violations = Vec::new();
    for token in missing_in_light {
        violations.push(format!(
            "[semantic-token-dark-light-parity] token `{token}` defined in `:root` is missing from `html[data-theme=\"light\"]` — add its WCAG AA light-theme counterpart in frontend-rs/styles/input.css (see {DESIGN_DOC_REF})"
        ));
    }
    for token in missing_in_dark {
        violations.push(format!(
            "[semantic-token-dark-light-parity] token `{token}` defined in `html[data-theme=\"light\"]` is missing from `:root` — add its WCAG AA dark-theme counterpart in frontend-rs/styles/input.css (see {DESIGN_DOC_REF})"
        ));
    }

    assert!(
        violations.is_empty(),
        "Semantic token parity violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn rust_templates_forbid_blur_and_dead_classes() {
    let dead_classes: &[(&str, &str)] = &[
        (
            "glass-panel",
            "Use an overlay (.af-popover / .af-modal) or an .af-section on the canvas",
        ),
        ("glass-hero", "Use .af-section or .af-canvas-section"),
        ("obs-sidebar-surface", "Use opaque .af-sidebar chrome"),
        ("obs-metric-strip", "Use .af-hairline-grid"),
        ("obs-vitals-grid", "Use .af-hairline-grid"),
    ];
    let blur_patterns = ["backdrop-blur", "backdrop-saturate"];
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        for (idx, line) in src.lines().enumerate() {
            let line_no = idx + 1;
            for &(dead, replacement) in dead_classes {
                if line_has_token_boundary(line, dead) {
                    violations.push(format!(
                        "[no-dead-obsidian-class] frontend-rs/{rel}:{line_no} uses retired `{dead}` — {replacement} (see {DESIGN_DOC_REF})"
                    ));
                }
            }
            for &blur in &blur_patterns {
                if line.contains(blur) {
                    violations.push(format!(
                        "[no-template-backdrop-blur] frontend-rs/{rel}:{line_no} uses `{blur}` — replace with opaque `bg-[var(--af-bg-chrome)]` or `.af-surface-overlay` (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Rust template blur/dead-class contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// The dashboard is served with `style-src 'self'`, so the browser drops a
/// `style="..."` attribute and reports a policy violation. A computed value is
/// set as one property on the style object instead (`style:width=...` or
/// `style=("--name", ...)`), which the policy allows.
#[test]
fn rust_templates_never_emit_a_style_attribute() {
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        for (idx, line) in src.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            let mut rest = code;
            while let Some(at) = rest.find("style=") {
                let before = rest[..at].chars().next_back();
                let after = rest[at + "style=".len()..].chars().next();
                let is_attribute = before.is_none_or(|ch| ch.is_whitespace() || ch == '<');
                // `style=("name", value)` sets a single property and is allowed.
                if is_attribute && after != Some('(') {
                    violations.push(format!(
                        "[no-style-attribute] frontend-rs/{rel}:{} sets a whole `style` attribute, which the content security policy drops — use a class, or one property through `style:name=...` (see {DESIGN_DOC_REF})",
                        idx + 1
                    ));
                }
                rest = &rest[at + "style=".len()..];
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Inline style contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn rust_templates_forbid_legacy_glass_classes() {
    let legacy_replacements: &[(&str, &str)] = &[
        ("glass-button-primary", ".af-btn-primary"),
        ("glass-button", ".af-btn"),
        ("glass-card", ".af-section, .af-tile or .af-row"),
        ("glass-input", ".af-input"),
        ("obs-tab-pill", ".af-tab / .af-tab-active"),
        ("obs-telemetry-surface", ".af-canvas-section"),
    ];

    let mut violations = Vec::new();
    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        for (idx, line) in src.lines().enumerate() {
            let line_no = idx + 1;
            for &(legacy, replacement) in legacy_replacements {
                if line.contains(legacy) {
                    violations.push(format!(
                        "[no-legacy-glass-class] frontend-rs/{rel}:{line_no} uses retired `{legacy}` — migrate to {replacement} (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Legacy glass class contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn overlays_never_combine_with_page_surface_classes() {
    let overlays = ["af-popover", "af-toast", "af-modal", "af-drawer"];
    let page_surfaces = ["glass-card", "af-section", "af-tile", "af-row"];
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        for (idx, line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let matched_surface = page_surfaces
                .iter()
                .copied()
                .find(|surface| line_has_token_boundary(line, surface));
            let Some(surface) = matched_surface else {
                continue;
            };

            for &overlay in &overlays {
                if line_has_token_boundary(line, overlay) {
                    violations.push(format!(
                        "[overlay-page-separation] frontend-rs/{rel}:{line_no} combines overlay `{overlay}` with page surface `{surface}` — use `{overlay}` alone for opaque floating surfaces (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Overlay/page separation contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// Classes retired by the one-surface redesign: bordered cards, nested wells,
/// pill tabs, badge capsules and boxed banners.
const RETIRED_BOX_AND_PILL_CLASSES: &[(&str, &str)] = &[
    (
        "af-card",
        ".af-section (content) or .af-option (a clickable choice)",
    ),
    ("af-card-interactive", ".af-option"),
    (
        "af-surface-inset",
        ".af-row, .af-tile, .af-subsection or .af-code",
    ),
    ("af-tab-pill", ".af-tab inside .af-tabs or .af-segmented"),
    ("af-tab-pill-active", ".af-tab-active"),
    ("af-badge", ".af-status (a state) or .af-tag (a plain fact)"),
    ("af-status-pill", ".af-connection"),
    ("af-warning-banner", ".af-notice.af-notice-warn"),
    ("af-danger-banner", ".af-notice.af-notice-danger"),
    ("obs-touch-pills", ".obs-touch-strip"),
];

#[derive(Debug)]
struct CssRule {
    selector: String,
    selector_line: usize,
    at_rules: Vec<String>,
    declarations: Vec<(usize, String, String)>,
}

enum CssFrame {
    AtRule {
        header: String,
    },
    StyleRule {
        selector: String,
        selector_line: usize,
        declarations: Vec<(usize, String, String)>,
    },
}

fn push_css_declaration(target: &mut Vec<(usize, String, String)>, raw: &str, line_no: usize) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some((prop, val)) = trimmed.split_once(':') {
        let prop = prop.trim();
        let val = val.split_whitespace().collect::<Vec<_>>().join(" ");
        if !prop.is_empty() {
            target.push((line_no, prop.to_string(), val));
        }
    }
}

/// The animation name when `header` opens a `@keyframes` block (vendor-prefixed
/// forms included).
fn keyframes_name(header: &str) -> Option<&str> {
    let (keyword, name) = header.split_once(' ')?;
    keyword
        .ends_with("keyframes")
        .then(|| name.trim().trim_matches(|c| c == '"' || c == '\''))
}

/// Gives an `af-v2-*` keyframe step (`0%, 80%`) the v2 scope prefix, so every
/// guard holds it to the v2 rules. Steps of other animations stay unprefixed
/// and are held to the one-surface rules.
fn scope_keyframe_step(selector: String, at_rules: &[String]) -> String {
    let is_v2 = at_rules
        .iter()
        .filter_map(|header| keyframes_name(header))
        .any(|name| name.starts_with("af-v2-"));
    if !is_v2 {
        return selector;
    }
    split_top_level_commas(&selector)
        .into_iter()
        .map(|step| format!(r#"[data-ui="v2"] {}"#, step.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parses comment-stripped CSS into flat style-rule blocks with their enclosing
/// at-rules (`@layer`, `@media`, `@supports`, `@container`, `@keyframes`) and
/// 1-based line numbers for both selectors and declarations. `@keyframes` steps
/// are rules too; see `scope_keyframe_step` for their selector.
fn parse_css_rules(css: &str) -> Vec<CssRule> {
    let mut rules = Vec::new();
    let mut stack: Vec<CssFrame> = Vec::new();
    let mut buf = String::new();
    let mut buf_start_line: usize = 1;
    let mut line_no: usize = 1;
    let mut paren_depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    for ch in css.chars() {
        if ch == '\n' {
            line_no += 1;
        }
        if let Some(quote) = in_string {
            buf.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            if buf.trim().is_empty() {
                buf_start_line = line_no;
            }
            in_string = Some(ch);
            buf.push(ch);
            continue;
        }

        match ch {
            '(' => {
                if buf.trim().is_empty() {
                    buf_start_line = line_no;
                }
                paren_depth += 1;
                buf.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                buf.push(ch);
            }
            '{' if paren_depth == 0 => {
                let normalized = buf.split_whitespace().collect::<Vec<_>>().join(" ");
                if normalized.starts_with('@') {
                    stack.push(CssFrame::AtRule { header: normalized });
                } else {
                    stack.push(CssFrame::StyleRule {
                        selector: normalized,
                        selector_line: buf_start_line,
                        declarations: Vec::new(),
                    });
                }
                buf.clear();
            }
            ';' if paren_depth == 0 => {
                if let Some(CssFrame::StyleRule { declarations, .. }) = stack.last_mut() {
                    push_css_declaration(declarations, &buf, buf_start_line);
                }
                buf.clear();
            }
            '}' if paren_depth == 0 => {
                if let Some(CssFrame::StyleRule { declarations, .. }) = stack.last_mut() {
                    push_css_declaration(declarations, &buf, buf_start_line);
                }
                buf.clear();

                if let Some(CssFrame::StyleRule {
                    selector,
                    selector_line,
                    declarations,
                }) = stack.pop()
                {
                    let at_rules: Vec<String> = stack
                        .iter()
                        .filter_map(|f| match f {
                            CssFrame::AtRule { header } => Some(header.clone()),
                            CssFrame::StyleRule { .. } => None,
                        })
                        .collect();
                    rules.push(CssRule {
                        selector: scope_keyframe_step(selector, &at_rules),
                        selector_line,
                        at_rules,
                        declarations,
                    });
                }
            }
            _ => {
                if buf.trim().is_empty() && !ch.is_whitespace() {
                    buf_start_line = line_no;
                }
                buf.push(ch);
            }
        }
    }

    rules
}

fn selector_starts_with_v2_attr(sel: &str) -> bool {
    let Some(rest) = sel.strip_prefix(r#"[data-ui="v2"]"#) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with(' ')
        || rest.starts_with('>')
        || rest.starts_with('+')
        || rest.starts_with('~')
        || rest.starts_with(':')
        || rest.starts_with('.')
        || rest.starts_with('[')
}

/// Returns true if a single selector starts with `[data-ui="v2"]` or
/// `html[data-theme="light"|"dark"] [data-ui="v2"]`, which is the required scope
/// for the UI v2 radius scale (`var(--af-radius-sm|md|lg)`).
fn is_v2_radius_selector(sel: &str) -> bool {
    let sel = sel.trim();
    if selector_starts_with_v2_attr(sel) {
        return true;
    }
    for prefix in [
        r#"html[data-theme="light"] "#,
        r#"html[data-theme="dark"] "#,
    ] {
        if let Some(rest) = sel.strip_prefix(prefix) {
            return selector_starts_with_v2_attr(rest.trim_start());
        }
    }
    false
}

/// Returns true if a single selector is scoped under `[data-ui="v2"]`, optionally
/// preceded by a root `html[...]` theme, touch-mode, or reduced-motion qualifier.
fn is_v2_scoped_selector(sel: &str) -> bool {
    let sel = sel.trim();
    if is_v2_radius_selector(sel) {
        return true;
    }
    for prefix in [
        r#"html[data-touch-mode="true"] "#,
        r#"html:not([data-touch-mode="false"]) "#,
        r#"html[data-reduced-motion="true"] "#,
    ] {
        if let Some(rest) = sel.strip_prefix(prefix) {
            return selector_starts_with_v2_attr(rest.trim_start());
        }
    }
    false
}

fn rule_is_v2_radius_scoped(selector_list: &str) -> bool {
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty() && parts.iter().all(|sel| is_v2_radius_selector(sel))
}

fn rule_is_v2_scoped(selector_list: &str) -> bool {
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty() && parts.iter().all(|sel| is_v2_scoped_selector(sel))
}

fn is_allowed_v1_radius_value(value: &str) -> bool {
    let value = value.trim().trim_end_matches(';').trim();
    let value = value.trim_end_matches("!important").trim();
    !value.is_empty()
        && value.split_whitespace().all(|part| {
            matches!(
                part,
                "0" | "0px" | "50%" | "inherit" | "var(--obs-radius-control)"
            )
        })
}

fn is_allowed_v2_radius_value(value: &str) -> bool {
    let value = value.trim().trim_end_matches(';').trim();
    let value = value.trim_end_matches("!important").trim();
    !value.is_empty()
        && value.split_whitespace().all(|part| {
            matches!(
                part,
                "0" | "0px"
                    | "4px"
                    | "50%"
                    | "inherit"
                    | "var(--obs-radius-control)"
                    | "var(--af-radius-sm)"
                    | "var(--af-radius-md)"
                    | "var(--af-radius-lg)"
            )
        })
}

/// Returns true if a single CSS selector contains `[data-ui="v2"]` inside a
/// `:has(...)` pseudo-class (such as a shell frame hook like
/// `[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"])`).
fn is_v2_frame_hook_selector(sel: &str) -> bool {
    let mut rest = sel;
    while let Some(pos) = rest.find(":has(") {
        let after = &rest[pos + ":has(".len()..];
        let mut depth: usize = 1;
        let mut in_string: Option<char> = None;
        let mut escaped = false;
        let mut end = None;
        for (idx, ch) in after.char_indices() {
            if let Some(quote) = in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    in_string = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => in_string = Some(ch),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end_idx) = end else {
            break;
        };
        let args = &after[..end_idx];
        if args.contains(r#"[data-ui="v2"]"#) || args.contains("[data-ui='v2']") {
            return true;
        }
        rest = &after[end_idx + 1..];
    }
    false
}

fn rule_touches_v2(selector_list: &str) -> bool {
    split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|sel| is_v2_scoped_selector(sel) || is_v2_frame_hook_selector(sel))
}

/// Splits a single selector into its compound selectors at top-level
/// combinators (descendant, `>`, `+`, `~`).
fn selector_compounds(sel: &str) -> Vec<&str> {
    let mut compounds = Vec::new();
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    let mut last_split: usize = 0;

    for (idx, ch) in sel.char_indices() {
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_string = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ' ' | '\t' | '\n' | '>' | '+' | '~' if paren_depth == 0 && bracket_depth == 0 => {
                compounds.push(&sel[last_split..idx]);
                last_split = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    compounds.push(&sel[last_split..]);
    compounds.retain(|compound| !compound.is_empty());
    compounds
}

/// Extracts the rightmost compound selector (subject) from a single CSS selector.
fn selector_subject(sel: &str) -> &str {
    selector_compounds(sel.trim()).last().copied().unwrap_or("")
}

/// Returns true if a single CSS selector targets a floating overlay surface
/// (popover, `.af-menu`, `dialog`, or drawer) rather than page content.
fn is_v2_overlay_selector(sel: &str) -> bool {
    let subject = selector_subject(sel);
    if subject.is_empty() {
        return false;
    }

    for wrapper in [":is(", ":where("] {
        if let Some(rest) = subject.strip_prefix(wrapper) {
            if let Some(inner) = rest.strip_suffix(')') {
                let parts: Vec<&str> = split_top_level_commas(inner)
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                return !parts.is_empty() && parts.iter().all(|s| is_v2_overlay_selector(s));
            }
        }
    }

    // Separate attribute selectors from tag/class parts and drop pseudo-classes/elements.
    let mut base = String::new();
    let mut has_popover_attr = false;
    let mut bracket_depth: usize = 0;
    let mut attr_buf = String::new();
    for ch in subject.chars() {
        match ch {
            '[' => {
                bracket_depth += 1;
                if bracket_depth == 1 {
                    attr_buf.clear();
                }
            }
            ']' => {
                if bracket_depth == 1 {
                    let attr = attr_buf.trim();
                    if attr == "popover" || attr.starts_with("popover=") {
                        has_popover_attr = true;
                    }
                }
                bracket_depth = bracket_depth.saturating_sub(1);
            }
            ':' if bracket_depth == 0 => break,
            _ if bracket_depth > 0 => attr_buf.push(ch),
            _ => base.push(ch),
        }
    }

    if has_popover_attr {
        return true;
    }

    let mut pieces = base.split('.');
    if let Some(tag) = pieces.next() {
        if tag.eq_ignore_ascii_case("dialog") {
            return true;
        }
    }

    for cls in pieces {
        if cls == "af-menu"
            || cls == "af-popover"
            || cls == "af-v2-popover"
            || cls.ends_with("-popover")
            || cls == "af-drawer"
            || cls == "af-v2-drawer"
            || cls.ends_with("-drawer")
        {
            return true;
        }
    }

    false
}

fn rule_is_v2_overlay(selector_list: &str) -> bool {
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty() && parts.iter().all(|sel| is_v2_overlay_selector(sel))
}

fn is_allowed_v2_box_shadow(selector_list: &str, value: &str) -> bool {
    let val = value.trim().trim_end_matches("!important").trim();
    if val == "none" {
        return true;
    }
    val == "var(--af-v2-shadow-popover)" && rule_is_v2_overlay(selector_list)
}

#[test]
fn css_has_no_cards_wells_or_pills_and_only_three_radii() {
    let css = strip_css_comments(&read_input_css());
    let mut violations = Vec::new();

    for (idx, line) in css.lines().enumerate() {
        let line_no = idx + 1;
        for &(retired, replacement) in RETIRED_BOX_AND_PILL_CLASSES {
            if line_has_token_boundary(line, &format!(".{retired}")) {
                violations.push(format!(
                    "[no-box-or-pill-rule] frontend-rs/styles/input.css:{line_no} styles retired `.{retired}` — use {replacement} (see {DESIGN_DOC_REF})"
                ));
            }
        }

        if let Some((property, _value)) = line.split_once(':') {
            let property = property.trim();
            if property.starts_with("--obs-radius-") && property != "--obs-radius-control" {
                violations.push(format!(
                    "[single-radius-token] frontend-rs/styles/input.css:{line_no} defines `{property}` — `--obs-radius-control` is the only `--obs-radius-*` token (see {DESIGN_DOC_REF})"
                ));
            }
        }
    }

    violations.extend(css_radius_violations(&css));

    assert!(
        violations.is_empty(),
        "One-surface & UI v2 radius CSS contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// Selector-aware radius violations in comment-stripped CSS.
fn css_radius_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();

    // Selector-aware radius enforcement:
    // - One-surface CSS: only `0`, `var(--obs-radius-control)` (4px), or `50%`.
    // - UI v2 CSS (every selector starts with `[data-ui="v2"]` or
    //   `html[data-theme="light"] [data-ui="v2"]`): permits `0`, `4px`, `50%`,
    //   `var(--obs-radius-control)`, and `var(--af-radius-sm|md|lg)` (6/8/12px).
    for rule in parse_css_rules(css) {
        let in_v2_scope = rule_is_v2_radius_scoped(&rule.selector);
        for (line_no, property, value) in &rule.declarations {
            let is_radius = property == "border-radius"
                || (property.starts_with("border-") && property.ends_with("-radius"));
            if !is_radius {
                continue;
            }
            let allowed = if in_v2_scope {
                is_allowed_v2_radius_value(value)
            } else {
                is_allowed_v1_radius_value(value)
            };
            if !allowed {
                if in_v2_scope {
                    violations.push(format!(
                        "[v2-radius-scale] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — UI v2 corners must use `0`, `4px`, `50%`, `var(--obs-radius-control)`, or `var(--af-radius-sm|md|lg)` (see {DESIGN_DOC_REF})",
                        rule.selector
                    ));
                } else {
                    violations.push(format!(
                        "[three-radii] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — one-surface corners are `0`, `var(--obs-radius-control)` or `50%`; UI v2 radii require a `[data-ui=\"v2\"]` selector prefix (see {DESIGN_DOC_REF})",
                        rule.selector
                    ));
                }
            }
        }
    }

    violations
}

fn selector_requires_v2_scope(sel: &str) -> bool {
    sel.contains(".af-v2-") || sel.contains(".af-ov-")
}

fn selector_leaks_v2_scope(sel: &str) -> bool {
    selector_requires_v2_scope(sel) && !is_v2_scoped_selector(sel)
}

#[test]
fn v2_primitives_are_scoped_to_data_ui_v2() {
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let mut violations = Vec::new();

    let required_v2_primitives = [
        ".af-v2-panel",
        ".af-v2-chip",
        ".af-v2-icon-btn",
        ".af-v2-btn",
        ".af-v2-btn-primary",
        ".af-v2-kbd",
        ".af-v2-input",
        ".af-v2-card",
        ".af-v2-mark",
        ".af-v2-popover",
        ".af-v2-scroll",
        ".af-v2-divider",
    ];
    let mut found_in_layer: BTreeSet<&str> = BTreeSet::new();

    for rule in &rules {
        let in_components = rule.at_rules.iter().any(|at| at == "@layer components");
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if selector_leaks_v2_scope(sel) {
                violations.push(format!(
                    "[v2-scope-leak] frontend-rs/styles/input.css:{} styles `{sel}` outside `[data-ui=\"v2\"]` — every `.af-v2-*` and `.af-ov-*` selector must be prefixed with `[data-ui=\"v2\"]` (or `html[...] [data-ui=\"v2\"]`) so UI v2 never leaks to one-surface pages (see {DESIGN_DOC_REF})",
                    rule.selector_line
                ));
            }
            if in_components && is_v2_scoped_selector(sel) {
                for &prim in &required_v2_primitives {
                    if line_has_token_boundary(sel, prim) {
                        found_in_layer.insert(prim);
                    }
                }
            }
        }
    }

    for &prim in &required_v2_primitives {
        if !found_in_layer.contains(prim) {
            violations.push(format!(
                "[missing-v2-primitive] frontend-rs/styles/input.css is missing `{prim}` under `[data-ui=\"v2\"]` inside `@layer components` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 scoping contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn v2_radius_scale_tokens_are_exact() {
    let css = strip_css_comments(&read_input_css());
    let expected: [(&str, &str); 3] = [
        ("--af-radius-sm", "6px"),
        ("--af-radius-md", "8px"),
        ("--af-radius-lg", "12px"),
    ];

    let mut violations = Vec::new();
    let mut root_found: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut light_found: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();

    for rule in parse_css_rules(&css) {
        let is_root = rule.selector == ":root";
        let is_light = rule.selector == r#"html[data-theme="light"]"#;
        for (line_no, prop, val) in rule.declarations {
            if !prop.starts_with("--af-radius-") {
                continue;
            }
            if is_root {
                root_found.insert(prop, val);
            } else if is_light {
                light_found.insert(prop, val);
            } else {
                violations.push(format!(
                    "[v2-radius-token-scope] frontend-rs/styles/input.css:{line_no} defines `{prop}: {val}` inside `{}` — `--af-radius-*` tokens belong only in `:root` and `html[data-theme=\"light\"]` (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }

    for (theme, found) in [
        (":root", &root_found),
        (r#"html[data-theme="light"]"#, &light_found),
    ] {
        for &(name, expected_val) in &expected {
            match found.get(name) {
                Some(actual) if actual == expected_val => {}
                Some(actual) => violations.push(format!(
                    "[v2-radius-scale-value] `{name}` in `{theme}` is `{actual}`, expected `{expected_val}` (see {DESIGN_DOC_REF})"
                )),
                None => violations.push(format!(
                    "[v2-radius-scale-missing] `{name}` (`{expected_val}`) is missing from `{theme}` (see {DESIGN_DOC_REF})"
                )),
            }
        }
        for name in found.keys() {
            if !expected.iter().any(|(exp, _)| exp == &name.as_str()) {
                violations.push(format!(
                    "[v2-radius-scale-extra] unexpected token `{name}` in `{theme}` — only `--af-radius-sm|md|lg` (6/8/12px) are allowed; `--af-radius-xl` and `--af-radius-pill` are retired (see {DESIGN_DOC_REF})"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 radius scale token violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn extract_first_fn_args<'a>(value: &'a str, fn_prefix: &str) -> Option<&'a str> {
    let start = value.find(fn_prefix)? + fn_prefix.len();
    let rest = &value[start..];
    let mut depth: usize = 1;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..idx]);
                }
            }
            _ => {}
        }
    }
    None
}

fn has_css_gradient_fn(value: &str) -> bool {
    value.contains("linear-gradient(")
        || value.contains("radial-gradient(")
        || value.contains("conic-gradient(")
        || value.contains("repeating-linear-gradient(")
        || value.contains("repeating-radial-gradient(")
        || value.contains("repeating-conic-gradient(")
}

fn is_allowed_v1_gradient_declaration(selector: &str, property: &str, value: &str) -> bool {
    if rule_touches_v2(selector) {
        return false;
    }

    // 1. Single-color solid-token linear-gradient used for the flat switch thumb
    //    and inset DataGrid hairline rules (`linear-gradient(var(--af-x), var(--af-x))`).
    if let Some(args) = extract_first_fn_args(value, "linear-gradient(") {
        let stops: Vec<&str> = split_top_level_commas(args)
            .into_iter()
            .map(str::trim)
            .collect();
        if stops.len() == 2 && stops[0].starts_with("var(--af-") && stops[0] == stops[1] {
            return true;
        }
    }

    // 2. Topology dot-grid canvas (`radial-gradient(circle, var(--af-topo-dot-color) ...)`).
    if selector.contains(".af-topology-map")
        && value.starts_with("radial-gradient(circle, var(--af-topo-dot-color)")
    {
        return true;
    }

    // 3. Directional canvas fade overlays (`linear-gradient(to <dir>, transparent, var(--af-bg-canvas))`
    //    or reverse order) used on overflowing v1 tab strips.
    let allowed_canvas_fades = [
        "linear-gradient(to right, transparent, var(--af-bg-canvas))",
        "linear-gradient(to left, transparent, var(--af-bg-canvas))",
        "linear-gradient(to top, transparent, var(--af-bg-canvas))",
        "linear-gradient(to bottom, transparent, var(--af-bg-canvas))",
        "linear-gradient(to right, var(--af-bg-canvas), transparent)",
        "linear-gradient(to left, var(--af-bg-canvas), transparent)",
        "linear-gradient(to top, var(--af-bg-canvas), transparent)",
        "linear-gradient(to bottom, var(--af-bg-canvas), transparent)",
    ];
    if allowed_canvas_fades.contains(&value) {
        return true;
    }

    // 4. Alpha-only scroll strip edge fade mask (`mask-image: linear-gradient(...)` with #000 / transparent).
    if property == "mask-image" && value.starts_with("linear-gradient(to right, transparent, #000")
    {
        return true;
    }

    false
}

#[test]
fn css_gradients_are_strictly_bounded() {
    let css = strip_css_comments(&read_input_css());
    let violations = css_gradient_violations(&css);

    assert!(
        violations.is_empty(),
        "CSS gradient contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn css_gradient_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();

    for rule in parse_css_rules(css) {
        let touches_v2 = rule_touches_v2(&rule.selector);
        for (line_no, property, value) in &rule.declarations {
            if property == "--af-v2-brand-gradient" || value.contains("--af-v2-brand-gradient") {
                violations.push(format!(
                    "[no-v2-brand-gradient] frontend-rs/styles/input.css:{line_no} (`{}`) defines or references retired `--af-v2-brand-gradient` — UI v2 is flat and forbids gradients (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
                continue;
            }

            if has_css_gradient_fn(value) {
                if touches_v2 {
                    violations.push(format!(
                        "[no-v2-gradients] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — gradients are forbidden inside `[data-ui=\"v2\"]` (see {DESIGN_DOC_REF})",
                        rule.selector
                    ));
                } else if !is_allowed_v1_gradient_declaration(&rule.selector, property, value) {
                    violations.push(format!(
                        "[bounded-gradients] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — decorative gradients are forbidden (see {DESIGN_DOC_REF})",
                        rule.selector
                    ));
                }
            }
        }
    }

    violations
}

#[test]
fn v2_shadows_are_overlay_only() {
    let css = strip_css_comments(&read_input_css());
    let violations = css_shadow_violations(&css);

    assert!(
        violations.is_empty(),
        "UI v2 shadow contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn css_shadow_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();

    for rule in parse_css_rules(css) {
        let touches_v2 = rule_touches_v2(&rule.selector);
        for (line_no, property, value) in &rule.declarations {
            for retired in ["--af-v2-shadow-raised", "--af-v2-shadow-composer"] {
                if property == retired || value.contains(retired) {
                    violations.push(format!(
                        "[v2-retired-shadow-token] frontend-rs/styles/input.css:{line_no} (`{}`) defines or references retired `{retired}` — page content has no shadows; only overlays use `var(--af-v2-shadow-popover)` (see {DESIGN_DOC_REF})",
                        rule.selector
                    ));
                }
            }

            if !touches_v2 {
                continue;
            }

            if property == "box-shadow" && !is_allowed_v2_box_shadow(&rule.selector, value) {
                violations.push(format!(
                    "[v2-overlay-only-shadow] frontend-rs/styles/input.css:{line_no} (`{}`) sets `box-shadow: {value}` — inside `[data-ui=\"v2\"]`, `box-shadow` must be `none` or `var(--af-v2-shadow-popover)` on overlays (popover, `.af-menu`, `dialog`/drawer) only (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }

            if property == "text-shadow"
                && value.trim().trim_end_matches("!important").trim() != "none"
            {
                violations.push(format!(
                    "[v2-no-text-shadow] frontend-rs/styles/input.css:{line_no} (`{}`) sets `text-shadow: {value}` — `text-shadow` is forbidden in UI v2 (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }

            if matches!(
                property.as_str(),
                "backdrop-filter" | "-webkit-backdrop-filter"
            ) {
                violations.push(format!(
                    "[v2-no-backdrop-filter] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — `backdrop-filter` is forbidden in UI v2 (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }

            if matches!(property.as_str(), "filter" | "-webkit-filter")
                && value.contains("drop-shadow(")
            {
                violations.push(format!(
                    "[v2-no-drop-shadow] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — `drop-shadow()` is forbidden in UI v2 (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }

    violations
}

const ALLOWED_V2_BOX_BORDER_COLORS: &[&str] = &[
    "var(--af-v2-border-subtle)",
    "var(--af-v2-warn-rule)",
    "var(--af-v2-bad-rule)",
    "var(--af-v2-warn-hairline)",
    "var(--af-v2-bad-hairline)",
    "transparent",
];

// Dashboard shared addition to upstream to FlowAI at merge: the Dashboard tone
// left-rule tokens are accepted only on left-rule declarations (`border-left`,
// `border-left-color`, `border-inline-start*`), never on a full box outline.
const DASHBOARD_V2_LEFT_RULE_BORDER_COLORS: &[&str] =
    &["var(--af-v2-ok-rule)", "var(--af-v2-accent-rule)"];

fn is_v2_left_rule_border_property(property: &str) -> bool {
    matches!(property, "border-left" | "border-left-color")
        || property.starts_with("border-inline-start")
}

fn split_css_value_tokens(value: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut paren_depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in value.char_indices() {
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                if start.is_none() {
                    start = Some(idx);
                }
                in_string = Some(ch);
            }
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                paren_depth += 1;
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
            }
            c if c.is_whitespace() && paren_depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&value[s..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&value[s..]);
    }
    tokens
}

fn parse_css_length(tok: &str) -> Option<f64> {
    let lower = tok.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut idx = 0;
    let mut has_digit = false;
    let mut has_dot = false;
    while idx < bytes.len() {
        match bytes[idx] {
            b'0'..=b'9' => {
                has_digit = true;
                idx += 1;
            }
            b'.' if !has_dot => {
                has_dot = true;
                idx += 1;
            }
            _ => break,
        }
    }
    if !has_digit {
        return None;
    }
    let num: f64 = lower[..idx].parse().ok()?;
    let unit = &lower[idx..];
    if unit.is_empty() {
        return (num == 0.0).then_some(0.0);
    }
    let valid_unit = matches!(
        unit,
        "px" | "rem"
            | "em"
            | "ch"
            | "ex"
            | "vw"
            | "vh"
            | "vmin"
            | "vmax"
            | "cqi"
            | "cqb"
            | "cqw"
            | "cqh"
            | "pt"
            | "pc"
            | "cm"
            | "mm"
            | "in"
            | "q"
    );
    valid_unit.then_some(num)
}

fn parse_css_px_length(tok: &str) -> Option<f64> {
    let num = parse_css_length(tok)?;
    if num == 0.0 || tok.to_ascii_lowercase().ends_with("px") {
        Some(num)
    } else {
        None
    }
}

fn is_css_zero_length(tok: &str) -> bool {
    parse_css_length(tok) == Some(0.0)
}

fn is_css_border_width_token(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "thin" | "medium" | "thick"
    ) || parse_css_length(tok).is_some()
}

fn is_css_border_style_token(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
}

fn is_css_none_border_style(tok: &str) -> bool {
    matches!(tok.to_ascii_lowercase().as_str(), "none" | "hidden")
}

/// Returns true if a single CSS selector targets the `.af-v2-dot` status glyph.
/// Status glyphs are not boxes: the Live telemetry switch's off state draws
/// `.af-v2-dot` as a deliberate 1.5px hollow ring in `var(--af-fg-muted)`.
fn is_v2_status_glyph_selector(sel: &str) -> bool {
    let subject = selector_subject(sel);
    if subject.is_empty() {
        return false;
    }

    for wrapper in [":is(", ":where("] {
        if let Some(rest) = subject.strip_prefix(wrapper) {
            if let Some(inner) = rest.strip_suffix(')') {
                let parts: Vec<&str> = split_top_level_commas(inner)
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                return !parts.is_empty() && parts.iter().all(|s| is_v2_status_glyph_selector(s));
            }
        }
    }

    let mut base = String::new();
    let mut bracket_depth: usize = 0;
    for ch in subject.chars() {
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ':' if bracket_depth == 0 => break,
            _ if bracket_depth > 0 => {}
            _ => base.push(ch),
        }
    }

    base.split('.').skip(1).any(|cls| cls == "af-v2-dot")
}

fn rule_is_v2_status_glyph(selector_list: &str) -> bool {
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty() && parts.iter().all(|sel| is_v2_status_glyph_selector(sel))
}

/// Returns true only for the documented `.af-v2-dot` off-state hollow ring:
/// a `border` shorthand with an explicit px width of at most 1.5px and color `var(--af-fg-muted)`.
fn is_allowed_v2_status_glyph_border(property: &str, tokens: &[&str]) -> bool {
    if property != "border" {
        return false;
    }
    let mut width_px: Option<f64> = None;
    let mut has_style = false;
    let mut color_token: Option<&str> = None;
    for &tok in tokens {
        if is_css_border_style_token(tok) {
            if has_style || is_css_none_border_style(tok) {
                return false;
            }
            has_style = true;
        } else if is_css_border_width_token(tok) {
            if width_px.is_some() {
                return false;
            }
            let Some(px) = parse_css_px_length(tok) else {
                return false;
            };
            width_px = Some(px);
        } else {
            if color_token.is_some() {
                return false;
            }
            color_token = Some(tok);
        }
    }
    width_px.is_some_and(|px| px <= 1.5) && color_token == Some("var(--af-fg-muted)")
}

/// The top-level pseudo-classes of one compound selector, each with its
/// functional argument if it has one. Pseudo-elements, attribute selectors,
/// strings and escapes are skipped, and arguments are not descended into.
fn compound_pseudo_classes(compound: &str) -> Vec<(String, Option<&str>)> {
    let bytes = compound.as_bytes();
    let mut pseudo_classes = Vec::new();
    let mut i = 0;
    let mut bracket_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut in_string: Option<u8> = None;
    // The pseudo-class whose argument is open: (name, argument start).
    let mut open: Option<(String, usize)> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if let Some(quote) = in_string {
            if b == quote {
                in_string = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => in_string = Some(b),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                if paren_depth == 0 {
                    if let Some((name, start)) = open.take() {
                        pseudo_classes.push((name, Some(&compound[start..i])));
                    }
                }
            }
            b':' if bracket_depth == 0 && paren_depth == 0 => {
                let is_element = bytes.get(i + 1) == Some(&b':');
                let name_start = i + if is_element { 2 } else { 1 };
                let mut name_end = name_start;
                while bytes.get(name_end).is_some_and(|&c| is_css_ident_char(c)) {
                    name_end += 1;
                }
                let name = compound[name_start..name_end].to_ascii_lowercase();
                if !is_element {
                    if bytes.get(name_end) == Some(&b'(') {
                        open = Some((name, name_end + 1));
                    } else {
                        pseudo_classes.push((name, None));
                    }
                }
                i = name_end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    pseudo_classes
}

fn is_focus_pseudo_class(simple_selector: &str) -> bool {
    [":focus", ":focus-visible", ":focus-within"]
        .iter()
        .any(|pseudo| simple_selector.eq_ignore_ascii_case(pseudo))
}

/// Returns true if the compound can only match while it holds focus: a focus
/// pseudo-class of its own; `:is()`/`:where()` whose every alternative is a
/// focus pseudo-class; or `:has()` whose every alternative requires focus.
/// `:not()` and any other pseudo-class never count.
fn compound_requires_focus(compound: &str) -> bool {
    compound_pseudo_classes(compound)
        .into_iter()
        .any(|(name, argument)| match argument {
            None => is_focus_pseudo_class(&format!(":{name}")),
            Some(list) if name == "is" || name == "where" => split_top_level_commas(list)
                .into_iter()
                .all(|alternative| is_focus_pseudo_class(alternative.trim())),
            Some(list) if name == "has" => {
                split_top_level_commas(list).into_iter().all(|relative| {
                    selector_compounds(relative.trim())
                        .into_iter()
                        .any(compound_requires_focus)
                })
            }
            Some(_) => false,
        })
}

/// Returns true if a single CSS selector's subject requires focus. Focus on an
/// ancestor or sibling compound does not count.
fn selector_has_focus_pseudo(sel: &str) -> bool {
    compound_requires_focus(selector_subject(sel))
}

fn rule_is_v2_focus(selector_list: &str) -> bool {
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty() && parts.iter().all(|sel| selector_has_focus_pseudo(sel))
}

fn is_allowed_v2_border_color(token: &str, allow_focus_accent: bool, property: &str) -> bool {
    if token.eq_ignore_ascii_case("transparent") {
        return true;
    }
    if allow_focus_accent && token == "var(--af-v2-accent)" {
        return true;
    }
    if is_v2_left_rule_border_property(property)
        && DASHBOARD_V2_LEFT_RULE_BORDER_COLORS.contains(&token)
    {
        return true;
    }
    ALLOWED_V2_BOX_BORDER_COLORS.contains(&token)
}

fn is_allowed_v2_box_border(selector_list: &str, property: &str, value: &str) -> bool {
    if !rule_touches_v2(selector_list) || rule_is_v2_overlay(selector_list) {
        return true;
    }
    if !(property == "border" || property.starts_with("border-")) {
        return true;
    }
    // Radii are checked by the radius scale guard; table collapse/spacing are layout properties.
    if property == "border-radius"
        || property.ends_with("-radius")
        || property == "border-collapse"
        || property == "border-spacing"
    {
        return true;
    }

    let val = value.trim().trim_end_matches(';').trim();
    let val = val.trim_end_matches("!important").trim();
    let tokens = split_css_value_tokens(val);
    if tokens.is_empty() {
        return false;
    }

    if rule_is_v2_status_glyph(selector_list)
        && is_allowed_v2_status_glyph_border(property, &tokens)
    {
        return true;
    }

    let allow_focus_accent = rule_is_v2_focus(selector_list);

    if property == "border-color" || property.ends_with("-color") {
        return tokens
            .iter()
            .all(|tok| is_allowed_v2_border_color(tok, allow_focus_accent, property));
    }

    if matches!(
        property,
        "border"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "border-inline"
            | "border-inline-start"
            | "border-inline-end"
            | "border-block"
            | "border-block-start"
            | "border-block-end"
    ) {
        let mut has_zero_or_none = false;
        let mut color_tokens = Vec::new();
        for tok in &tokens {
            if is_css_border_style_token(tok) {
                if is_css_none_border_style(tok) {
                    has_zero_or_none = true;
                }
            } else if is_css_border_width_token(tok) {
                if is_css_zero_length(tok) {
                    has_zero_or_none = true;
                }
            } else {
                color_tokens.push(*tok);
            }
        }
        if color_tokens.is_empty() {
            // `border: 0` / `border: none` / `border-left: 0` draw no line;
            // `border: 1px solid` omits the color (implicitly `currentColor`) and fails.
            return has_zero_or_none;
        }
        return color_tokens
            .iter()
            .all(|tok| is_allowed_v2_border_color(tok, allow_focus_accent, property));
    }

    if property == "border-width" || property.ends_with("-width") {
        return tokens.iter().all(|tok| is_css_zero_length(tok));
    }
    if property == "border-style" || property.ends_with("-style") {
        return tokens.iter().all(|tok| is_css_none_border_style(tok));
    }
    if property == "border-image" || property.starts_with("border-image-") {
        return tokens
            .iter()
            .all(|tok| is_css_none_border_style(tok) || is_css_zero_length(tok));
    }

    false
}

#[test]
fn v2_boxes_use_subtle_lines() {
    let css = strip_css_comments(&read_input_css());
    let violations = css_box_line_violations(&css);

    assert!(
        violations.is_empty(),
        "UI v2 subtle-border contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn css_box_line_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();

    for rule in parse_css_rules(css) {
        for (line_no, property, value) in &rule.declarations {
            if !is_allowed_v2_box_border(&rule.selector, property, value) {
                violations.push(format!(
                    "[v2-subtle-box-border] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — UI v2 non-overlay borders may only use `var(--af-v2-border-subtle)`, the v2 tone rule/hairline tokens (`--af-v2-warn-rule`, `--af-v2-bad-rule`, `--af-v2-warn-hairline`, `--af-v2-bad-hairline`), `transparent`/`0`/`none`, `var(--af-v2-accent)` on selectors whose subject holds focus (`:focus`/`:focus-visible`/`:focus-within`), a `<= 1.5px` `var(--af-fg-muted)` ring on `.af-v2-dot`, or (Dashboard shared addition) `var(--af-v2-ok-rule)`/`var(--af-v2-accent-rule)` on left-rule declarations only (`border-left`, `border-left-color`, `border-inline-start*`) (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }

    violations
}

#[test]
fn v2_contract_helpers_enforce_boundaries() {
    // v2 scope helpers
    assert!(rule_is_v2_radius_scoped(r#"[data-ui="v2"] .af-v2-panel"#));
    assert!(rule_is_v2_radius_scoped(
        r#"html[data-theme="light"] [data-ui="v2"] .af-v2-panel"#
    ));
    assert!(!rule_is_v2_radius_scoped(".af-v2-panel"));
    assert!(!rule_is_v2_radius_scoped(
        r#"[data-ui="v2"] .af-v2-panel, .af-section"#
    ));
    assert!(rule_is_v2_scoped(
        r#"html[data-touch-mode="true"] [data-ui="v2"] .af-v2-btn"#
    ));
    assert!(rule_is_v2_scoped(
        r#"html[data-reduced-motion="true"] [data-ui="v2"] *"#
    ));
    assert!(selector_leaks_v2_scope(".af-v2-panel"));
    assert!(selector_leaks_v2_scope(".af-ov-kpi"));
    assert!(!selector_leaks_v2_scope(r#"[data-ui="v2"] .af-ov-kpi"#));
    assert!(!selector_leaks_v2_scope(
        r#"html[data-touch-mode="true"] [data-ui="v2"].af-overview .af-ov-kpi"#
    ));
    assert!(!selector_leaks_v2_scope(".af-section"));

    // Radius scale checks (Softened A: 0, 4px, 50%, sm 6 / md 8 / lg 12; xl & pill retired)
    assert!(is_allowed_v2_radius_value("4px"));
    assert!(is_allowed_v2_radius_value(
        "0 var(--af-radius-lg) var(--af-radius-lg) 0"
    ));
    assert!(is_allowed_v2_radius_value("var(--af-radius-sm)"));
    assert!(is_allowed_v2_radius_value("var(--af-radius-md)"));
    assert!(is_allowed_v2_radius_value("50%"));
    assert!(!is_allowed_v2_radius_value("var(--af-radius-xl)"));
    assert!(!is_allowed_v2_radius_value("var(--af-radius-pill)"));
    assert!(!is_allowed_v2_radius_value("18px"));
    assert!(!is_allowed_v1_radius_value("var(--af-radius-lg)"));

    // Template token boundary: `af-v2-card` does not trip retired `af-card`.
    assert!(!line_has_token_boundary(r#"class="af-v2-card""#, "af-card"));
    assert!(line_has_token_boundary(r#"class="af-card""#, "af-card"));

    // Gradients: forbidden everywhere inside v2 (including dock fades); v1 canvas fades remain allowed.
    assert!(!is_allowed_v1_gradient_declaration(
        r#"[data-ui="v2"] .af-v2-mark"#,
        "background",
        "linear-gradient(135deg, #6366f1, #06b6d4)"
    ));
    assert!(!is_allowed_v1_gradient_declaration(
        r#"[data-ui="v2"] .af-v2-chat-dock::before"#,
        "background",
        "linear-gradient(to top, var(--af-bg-canvas), transparent)"
    ));
    assert!(is_allowed_v1_gradient_declaration(
        ".af-tabs-wrap::after",
        "background",
        "linear-gradient(to left, var(--af-bg-canvas), transparent)"
    ));

    // Overlay detection & shadow rules
    assert!(is_v2_overlay_selector(r#"[data-ui="v2"] .af-v2-popover"#));
    assert!(is_v2_overlay_selector(
        r#"[data-ui="v2"] .af-v2-popover[data-align="start"]"#
    ));
    assert!(is_v2_overlay_selector(r#"[data-ui="v2"] .af-menu"#));
    assert!(is_v2_overlay_selector(
        r#"[data-ui="v2"] .af-v2-convos-drawer"#
    ));
    assert!(is_v2_overlay_selector(r#"[data-ui="v2"] dialog.af-modal"#));
    assert!(!is_v2_overlay_selector(
        r#"[data-ui="v2"] .af-v2-popover-anchor"#
    ));
    assert!(!is_v2_overlay_selector(
        r#"[data-ui="v2"] .af-v2-popover .af-v2-input"#
    ));
    assert!(!is_v2_overlay_selector(r#"[data-ui="v2"] .af-v2-panel"#));
    assert!(!is_v2_overlay_selector(
        r#"[data-ui="v2"] .af-v2-drawer-head"#
    ));

    assert!(is_allowed_v2_box_shadow(
        r#"[data-ui="v2"] .af-v2-popover"#,
        "var(--af-v2-shadow-popover)"
    ));
    assert!(is_allowed_v2_box_shadow(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "none"
    ));
    assert!(!is_allowed_v2_box_shadow(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "var(--af-v2-shadow-popover)"
    ));
    assert!(!is_allowed_v2_box_shadow(
        r#"[data-ui="v2"] .af-v2-input:focus-visible"#,
        "0 0 0 3px var(--af-v2-accent-soft)"
    ));

    // Box-line allowlist: non-overlay v2 borders may only use `--af-v2-border-subtle`,
    // v2 tone rule/hairline tokens, `transparent`/`0`/`none`, `--af-v2-accent` on selectors whose
    // subject holds `:focus`/`:focus-visible`/`:focus-within`, or a `<= 1.5px` `var(--af-fg-muted)` ring on
    // `.af-v2-dot`. Overlays remain exempt.
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-v2-border-strong)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-composer"#,
        "border",
        "1px solid var(--af-v2-border-default)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-card"#,
        "border-color",
        "var(--af-v2-border-default)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-popover .af-v2-input"#,
        "border",
        "1px solid var(--af-border-control)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-inline-end",
        "1px solid var(--af-border-overlay)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-popover, [data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-v2-border-default)"
    ));
    // Negative allowlist fixtures: raw hex, currentColor (explicit and implicit), rgba(...),
    // v1 tokens, and non-focus accent borders must all fail.
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid #2c3850"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-color",
        "#2c3850"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid currentColor"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid rgba(255, 255, 255, .2)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-color",
        "rgba(15, 23, 42, 0.25)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-border-hairline)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-fg-muted)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel, [data-ui="v2"] .af-v2-input:focus"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel:not(:focus-visible)"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel:not(:is(:focus-visible, :hover))"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel:is(:hover, :focus-visible)"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"]:focus-within .af-v2-panel"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot[data-tone="warn"]"#,
        "border",
        "3px solid #f59e0b"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot[data-tone="warn"]"#,
        "border",
        "1.5px solid #f59e0b"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot"#,
        "border",
        "2px solid var(--af-fg-muted)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot"#,
        "border",
        "solid var(--af-fg-muted)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot"#,
        "border",
        "1.5rem solid var(--af-fg-muted)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot, [data-ui="v2"] .af-v2-panel"#,
        "border",
        "1.5px solid var(--af-fg-muted)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-dot-wrap"#,
        "border",
        "1.5px solid var(--af-fg-muted)"
    ));
    // Positive allowlist fixtures: subtle, tone rules/hairlines, transparent/0/none,
    // focus-scoped accent, table layout properties, `.af-v2-dot` off-state ring, overlays, v1.
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-v2-border-subtle)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-approval"#,
        "border-left",
        "2px solid var(--af-v2-warn-rule)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-failure"#,
        "border-left",
        "2px solid var(--af-v2-bad-rule)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-fact"#,
        "border-left",
        "1px solid var(--af-v2-warn-hairline)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-failure-fact"#,
        "border-left",
        "1px solid var(--af-v2-bad-hairline)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-input"#,
        "border",
        "1px solid transparent"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-btn"#,
        "border",
        "0"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-btn"#,
        "border",
        "none"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel:focus-visible"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    // Dashboard shared addition: `*-rule` tone tokens only on left-rule declarations.
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-notice"#,
        "border-left",
        "2px solid var(--af-v2-accent-rule)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-notice-ok"#,
        "border-left-color",
        "var(--af-v2-ok-rule)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-grid table:focus-visible tr > td:first-child"#,
        "border-inline-start",
        "2px solid var(--af-v2-accent-rule)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border",
        "1px solid var(--af-v2-accent-rule)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-color",
        "var(--af-v2-ok-rule)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-panel"#,
        "border-top",
        "2px solid var(--af-v2-ok-rule)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-input:not(:disabled):focus-visible"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-input:focus, [data-ui="v2"] .af-v2-input:focus-visible"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-composer:focus-within"#,
        "border-color",
        "var(--af-v2-accent)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-telemetry-switch[aria-checked="false"] .af-v2-dot"#,
        "border",
        "1.5px solid var(--af-fg-muted)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-md .af-v2-md-body table"#,
        "border-collapse",
        "separate"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-md .af-v2-md-body table"#,
        "border-spacing",
        "0"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-scroll::-webkit-scrollbar-thumb"#,
        "background-color",
        "var(--af-v2-border-strong)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-popover"#,
        "border",
        "1px solid var(--af-v2-border-default)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-menu"#,
        "border",
        "1px solid var(--af-v2-border-default)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] .af-v2-convos-drawer"#,
        "border-inline-end",
        "1px solid var(--af-v2-border-default)"
    ));
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"] dialog.af-modal"#,
        "border",
        "1px solid var(--af-border-overlay)"
    ));
    assert!(is_allowed_v2_box_border(
        ".af-btn",
        "border",
        "1px solid var(--af-border-control)"
    ));

    // Doc-comment scope helper for `rust_templates_have_no_cards_wells_or_pills`.
    assert!(is_rust_doc_comment_line("/// Renders a rounded card."));
    assert!(is_rust_doc_comment_line(
        "    //! Module doc mentioning rounded."
    ));
    assert!(!is_rust_doc_comment_line(
        "// Regular comment with rounded."
    ));
    assert!(!is_rust_doc_comment_line(
        "//// Banner comment with rounded."
    ));
    assert!(!is_rust_doc_comment_line(r#"class="rounded-md""#));

    // Frame hooks: ancestor shell selectors gated on `:has(... [data-ui="v2"])` are
    // treated as v2 by gradient, shadow, and box-line guards without unlocking v2 radii.
    let frame_hook_main =
        r#"[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"])"#;
    let frame_hook_siblings = r#"[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"]) > :not(#dashboard-content)"#;
    let frame_hook_content = r#"#dashboard-content:has(> .af-flowai[data-ui="v2"])"#;
    assert!(rule_touches_v2(frame_hook_main));
    assert!(rule_touches_v2(frame_hook_siblings));
    assert!(rule_touches_v2(frame_hook_content));
    assert!(!rule_touches_v2(
        r#"[data-dashboard-main="true"]:has(> #dashboard-content > .af-settings)"#
    ));
    assert!(!rule_touches_v2(
        ".af-file-editor .af-editor-body:has(> .af-markdown-preview)"
    ));
    assert!(!rule_is_v2_radius_scoped(frame_hook_main));
    assert!(!is_allowed_v1_gradient_declaration(
        frame_hook_main,
        "background",
        "linear-gradient(to top, var(--af-bg-canvas), transparent)"
    ));
    assert!(!is_allowed_v2_box_shadow(
        frame_hook_main,
        "var(--af-v2-shadow-popover)"
    ));
    assert!(!is_allowed_v2_box_shadow(
        frame_hook_content,
        "0 4px 12px rgba(0, 0, 0, 0.25)"
    ));
    assert!(is_allowed_v2_box_shadow(frame_hook_main, "none"));
    assert!(!is_allowed_v2_box_border(
        frame_hook_main,
        "border",
        "1px solid var(--af-v2-border-default)"
    ));
    assert!(!is_allowed_v2_box_border(
        frame_hook_siblings,
        "border-bottom",
        "1px solid var(--af-border-control)"
    ));
    assert!(is_allowed_v2_box_border(
        frame_hook_content,
        "border-top",
        "1px solid var(--af-v2-border-subtle)"
    ));
}

#[test]
fn v2_focus_accent_requires_a_focused_subject() {
    let accent_line_allowed =
        |selector: &str| is_allowed_v2_box_border(selector, "border-color", "var(--af-v2-accent)");

    // Selectors that can match while the styled element does not hold focus.
    let rejected = [
        r#"[data-ui="v2"] .af-v2-panel:is(:hover, :focus-visible)"#,
        r#"[data-ui="v2"] .af-v2-panel:where(:focus, .is-active)"#,
        r#"[data-ui="v2"]:focus-within .af-v2-panel"#,
        r#"[data-ui="v2"] .af-v2-input-wrap:focus-within > .af-v2-panel"#,
        r#"[data-ui="v2"] .af-v2-input:focus + .af-v2-panel"#,
        r#"[data-ui="v2"] .af-v2-panel:has(> .a:focus-visible, > .b:hover)"#,
        r#"[data-ui="v2"] .af-v2-panel:has(> :not(:focus-visible))"#,
        r#"[data-ui="v2"]:has(:focus-visible) .af-v2-panel"#,
    ];
    let wrongly_allowed: Vec<&str> = rejected
        .into_iter()
        .filter(|selector| accent_line_allowed(selector))
        .collect();
    assert!(
        wrongly_allowed.is_empty(),
        "accent box lines allowed without a focused subject: {wrongly_allowed:#?}"
    );

    // Selectors that only match while the subject (or something it `:has`) holds focus.
    let allowed = [
        r#"[data-ui="v2"] .af-v2-input-wrap:focus-within"#,
        r#"[data-ui="v2"] .af-v2-convo-item:has(> .af-v2-convo-btn:focus-visible)"#,
        r#"[data-ui="v2"] .af-v2-panel:is(:focus, :focus-visible)"#,
        r#"[data-ui="v2"] .af-v2-panel:where(:focus-within)"#,
        r#"[data-ui="v2"] .af-v2-panel:hover:focus-visible"#,
        r#"[data-ui="v2"] .af-v2-panel:focus-visible::after"#,
    ];
    let wrongly_rejected: Vec<&str> = allowed
        .into_iter()
        .filter(|selector| !accent_line_allowed(selector))
        .collect();
    assert!(
        wrongly_rejected.is_empty(),
        "focused-subject accent box lines rejected: {wrongly_rejected:#?}"
    );
}

#[test]
fn keyframe_steps_are_held_to_the_same_guards() {
    type Guard = fn(&str) -> Vec<String>;
    let negative: [(&str, Guard, &str); 6] = [
        (
            "v2 keyframe radius",
            css_radius_violations,
            "@keyframes af-v2-pop { to { border-radius: 24px; } }",
        ),
        (
            "v2 keyframe gradient",
            css_gradient_violations,
            "@keyframes af-v2-pop { 0%, 50% { background: linear-gradient(red, blue); } }",
        ),
        (
            "v2 keyframe shadow",
            css_shadow_violations,
            "@keyframes af-v2-pop { 40% { box-shadow: 0 0 24px #000; } }",
        ),
        (
            "v2 keyframe box line",
            css_box_line_violations,
            "@layer components { @keyframes af-v2-pop { from { border-color: #f00; } } }",
        ),
        (
            "v1 keyframe radius",
            css_radius_violations,
            "@keyframes pop { to { border-radius: var(--af-radius-lg); } }",
        ),
        (
            "v1 keyframe gradient",
            css_gradient_violations,
            "@-webkit-keyframes pop { to { background: radial-gradient(red, blue); } }",
        ),
    ];
    let wrongly_passed: Vec<&str> = negative
        .iter()
        .filter(|(_, guard, css)| guard(css).is_empty())
        .map(|(name, _, _)| *name)
        .collect();
    assert!(
        wrongly_passed.is_empty(),
        "keyframe steps that escaped their guard: {wrongly_passed:?}"
    );

    // Every animation the stylesheet declares is parsed into steps (none dropped), and each
    // step lands on the side of the v2 scope its name implies. Only the global v1
    // `toast-slide-up` is required: page sections bring their own `af-v2-*` animations (FlowAI's
    // `af-v2-dot-pulse`, for example), and a branch that syncs this contract without them must
    // still pass.
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let declared: Vec<String> = css
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('@'))
        .filter_map(|line| {
            let header = line.split('{').next()?.trim();
            keyframes_name(header).map(str::to_string)
        })
        .collect();
    assert!(
        declared.iter().any(|name| name == "toast-slide-up"),
        "`@keyframes toast-slide-up` is missing from input.css"
    );
    for name in &declared {
        let steps: Vec<&CssRule> = rules
            .iter()
            .filter(|rule| {
                rule.at_rules
                    .iter()
                    .any(|at| keyframes_name(at) == Some(name.as_str()))
            })
            .collect();
        assert!(
            !steps.is_empty(),
            "`@keyframes {name}` steps were dropped by the parser"
        );
        for step in steps {
            assert_eq!(
                rule_touches_v2(&step.selector),
                name.starts_with("af-v2-"),
                "`@keyframes {name}` step `{}` is on the wrong side of the v2 scope",
                step.selector
            );
        }
    }
}

/// Returns true only for Rust outer (`///`, not `////`) and inner (`//!`) doc-comment lines.
fn is_rust_doc_comment_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    (trimmed.starts_with("///") && !trimmed.starts_with("////")) || trimmed.starts_with("//!")
}

/// Splits a source line into class-like tokens (`w-2.5`, `rounded-full`, `md:h-4`).
fn class_tokens(line: &str) -> impl Iterator<Item = &str> {
    line.split(|ch: char| {
        !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/' | ':' | '[' | ']'))
    })
    .filter(|token| !token.is_empty())
    .map(|token| token.rsplit(':').next().unwrap_or(token))
}

#[test]
fn rust_templates_have_no_cards_wells_or_pills() {
    let retired_radius_suffixes = ["xs", "md", "lg", "xl", "2xl", "3xl", "4xl"];
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        for (idx, line) in src.lines().enumerate() {
            let line_no = idx + 1;
            if is_rust_doc_comment_line(line) {
                continue;
            }
            for &(retired, replacement) in RETIRED_BOX_AND_PILL_CLASSES {
                if line_has_token_boundary(line, retired) {
                    violations.push(format!(
                        "[no-box-or-pill-class] frontend-rs/{rel}:{line_no} uses retired `{retired}` — use {replacement} (see {DESIGN_DOC_REF})"
                    ));
                }
            }

            let tokens: Vec<&str> = class_tokens(line).collect();
            for token in &tokens {
                let Some(rest) = token.strip_prefix("rounded") else {
                    continue;
                };
                // `rounded-sm`, `rounded-none`, `rounded-full` and their side
                // variants (`rounded-t-sm`) are the whole vocabulary.
                let size = rest.rsplit('-').next().unwrap_or("");
                let retired = rest.is_empty()
                    || retired_radius_suffixes.contains(&size)
                    || size.starts_with('[');
                if retired {
                    violations.push(format!(
                        "[three-radii] frontend-rs/{rel}:{line_no} uses `{token}` — corners are square, `rounded-sm` (the 4px control radius) or a circle (see {DESIGN_DOC_REF})"
                    ));
                }
            }

            // A full radius is a circle only: a dot or an avatar with equal sides.
            if tokens.contains(&"rounded-full") {
                let side = |prefix: &str| -> Vec<&str> {
                    tokens
                        .iter()
                        .filter_map(|token| token.strip_prefix(prefix))
                        .collect()
                };
                let widths = side("w-");
                let heights = side("h-");
                let is_circle = !widths.is_empty() && widths.iter().any(|w| heights.contains(w));
                if !is_circle {
                    violations.push(format!(
                        "[no-capsule] frontend-rs/{rel}:{line_no} uses `rounded-full` on something that is not a circle — capsules are retired; give dots and avatars equal `w-*`/`h-*` on the same line (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "One-surface template contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}
