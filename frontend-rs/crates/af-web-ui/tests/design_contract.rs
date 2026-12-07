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
    /// The 1-based line of each selector in `selector`'s top-level comma list.
    selector_lines: Vec<usize>,
    /// True for a rule nested inside another style rule (CSS nesting, `&:hover`).
    nested: bool,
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
        selector_lines: Vec<usize>,
        nested: bool,
        declarations: Vec<(usize, String, String)>,
    },
}

/// The 1-based line of each non-empty selector in a raw (unnormalized) selector
/// list whose first non-blank character sits on `first_line`.
fn raw_selector_lines(raw: &str, first_line: usize) -> Vec<usize> {
    let lead = raw.len() - raw.trim_start().len();
    let mut lines = Vec::new();
    let mut offset = 0;
    for part in split_top_level_commas(raw) {
        let part_lead = part.len() - part.trim_start().len();
        if !part.trim().is_empty() {
            let start = (offset + part_lead).max(lead);
            lines.push(first_line + raw[lead..start].matches('\n').count());
        }
        offset += part.len() + 1;
    }
    lines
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
                    let nested = stack
                        .iter()
                        .any(|frame| matches!(frame, CssFrame::StyleRule { .. }));
                    stack.push(CssFrame::StyleRule {
                        selector: normalized,
                        selector_line: buf_start_line,
                        selector_lines: raw_selector_lines(&buf, buf_start_line),
                        nested,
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
                    selector_lines,
                    nested,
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
                        selector_lines,
                        nested,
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
    let chain = selector_compound_chain(sel);
    let Some(&(first, next_combinator)) = chain.first() else {
        return false;
    };
    let Some(rest) = first.strip_prefix(r#"[data-ui="v2"]"#) else {
        return false;
    };
    if !(rest.is_empty() || rest.starts_with(':') || rest.starts_with('.') || rest.starts_with('['))
    {
        return false;
    }
    !matches!(next_combinator, Some('+' | '~'))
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

// Svc/Mkt exception, to upstream to FlowAI at merge: the Outline dialog footer divider
// resolves to `border-default` on the dark v1 Network host, where `border-subtle` disappears
// (`--af-svc-outline-divider`). It is accepted only as
// `border-top-color: var(--af-svc-outline-divider)`, and only when every selector in the list
// targets `.af-svc-outline-foot`; nowhere else, and never on a full box outline.
const SVCMKT_V2_OUTLINE_DIVIDER_COLOR: &str = "var(--af-svc-outline-divider)";
const SVCMKT_V2_OUTLINE_DIVIDER_CLASS: &str = ".af-svc-outline-foot";

fn is_svcmkt_v2_outline_divider(selector_list: &str, property: &str, tokens: &[&str]) -> bool {
    if property != "border-top-color" || tokens != [SVCMKT_V2_OUTLINE_DIVIDER_COLOR] {
        return false;
    }
    let parts: Vec<&str> = split_top_level_commas(selector_list)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !parts.is_empty()
        && parts.iter().all(|sel| {
            let subject = selector_subject(sel);
            subject
                .match_indices(SVCMKT_V2_OUTLINE_DIVIDER_CLASS)
                .any(|(at, class)| {
                    !subject[at + class.len()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                })
        })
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

    if is_svcmkt_v2_outline_divider(selector_list, property, &tokens) {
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

/// Network & Cluster tone lines that the box-line allowlist does not cover:
/// (selector, property, value). Each entry is matched exactly, so no other rule
/// can use these colors on a border.
const NC_TONE_LINE_EXEMPTIONS: &[(&str, &str, &str)] = &[
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-callout"#,
        "border-left",
        "2px solid var(--af-v2-callout-rule)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-callout-facts > *"#,
        "border-left",
        "1px solid var(--af-v2-callout-hairline)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) :is(.obs-checkbox, input[type="checkbox"]):not(.af-v2-switch):checked"#,
        "border-color",
        "var(--af-v2-accent-strong)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-notice"#,
        "border-left",
        "2px solid var(--af-v2-accent)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-notice-ok"#,
        "border-left-color",
        "var(--af-v2-ok-rule)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-notice-info"#,
        "border-left-color",
        "var(--af-v2-accent)",
    ),
];

fn css_box_line_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();

    for rule in parse_css_rules(css) {
        for (line_no, property, value) in &rule.declarations {
            let exempt = NC_TONE_LINE_EXEMPTIONS
                .iter()
                .any(|(sel, prop, val)| rule.selector == *sel && property == prop && value == val);
            if !exempt && !is_allowed_v2_box_border(&rule.selector, property, value) {
                violations.push(format!(
                    "[v2-subtle-box-border] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — UI v2 non-overlay borders may only use `var(--af-v2-border-subtle)`, the v2 tone rule/hairline tokens (`--af-v2-warn-rule`, `--af-v2-bad-rule`, `--af-v2-warn-hairline`, `--af-v2-bad-hairline`), `transparent`/`0`/`none`, `var(--af-v2-accent)` on selectors whose subject holds focus (`:focus`/`:focus-visible`/`:focus-within`), a `<= 1.5px` `var(--af-fg-muted)` ring on `.af-v2-dot`, or (Dashboard shared addition) `var(--af-v2-ok-rule)`/`var(--af-v2-accent-rule)` on left-rule declarations only (`border-left`, `border-left-color`, `border-inline-start*`), or (Svc/Mkt, the Outline divider on the dark v1 Network host) `border-top-color: var(--af-svc-outline-divider)` on `.af-svc-outline-foot` only (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }

    violations
}

/// Intentional UI v2 outline declarations whose target differs from the
/// standard focused-subject `2px solid var(--af-v2-accent)` pattern:
/// `(selector, property, value)`.
const V2_OUTLINE_EXEMPTIONS: &[(&str, &str, &str)] = &[
    (
        r#"[data-ui="v2"].af-files.af-mcb .af-mcb-ai-input"#,
        "outline",
        "1px solid color-mix(in srgb, var(--af-v2-accent) 45%, transparent)",
    ),
    (
        r#"[data-ui="v2"] .af-fs-panel[data-dragging="true"]"#,
        "outline",
        "2px dashed var(--af-v2-accent)",
    ),
    (
        r#"[data-ui="v2"].af-files .af-file-editor .af-editor-body:focus-within::after"#,
        "outline",
        "1px solid var(--af-fx-ed-ring)",
    ),
    // Focus sits on the visually hidden native <input:focus-visible> rather than its adjacent
    // styled radio span.
    (
        r#"[data-ui="v2"]:where(.af-settings) .af-set-choice > input.af-set-radio-input:focus-visible + span.af-set-radio"#,
        "outline",
        "2px solid var(--af-v2-accent)",
    ),
    // Focus stays on the aria-activedescendant <table> while painting the ring on the active
    // cursor row.
    (
        r#"[data-ui="v2"]:where(:not(.af-streaming)):is(.af-users, .af-quotas, .af-audit) .af-grid table:focus-visible tbody tr[aria-selected="true"]"#,
        "outline",
        "2px solid var(--af-v2-accent)",
    ),
];

fn is_allowed_v2_outline(selector_list: &str, property: &str, value: &str) -> bool {
    let val = value.trim().trim_end_matches(';').trim();
    let val = val.trim_end_matches("!important").trim();
    let tokens = split_css_value_tokens(val);
    if tokens.is_empty() {
        return false;
    }
    let allow_focus_accent = rule_is_v2_focus(selector_list);
    match property {
        "outline" => {
            if tokens.len() == 1
                && (tokens[0].eq_ignore_ascii_case("none") || is_css_zero_length(tokens[0]))
            {
                return true;
            }
            let has_transparent = tokens
                .iter()
                .any(|tok| tok.eq_ignore_ascii_case("transparent"));
            if has_transparent
                && tokens.iter().all(|tok| {
                    tok.eq_ignore_ascii_case("transparent")
                        || is_css_border_width_token(tok)
                        || is_css_border_style_token(tok)
                })
            {
                return true;
            }
            if allow_focus_accent && tokens.len() == 3 {
                let has_2px = tokens
                    .iter()
                    .any(|tok| *tok == "2px" || tok.eq_ignore_ascii_case("2px"));
                let has_solid = tokens.iter().any(|tok| tok.eq_ignore_ascii_case("solid"));
                let has_accent = tokens.contains(&"var(--af-v2-accent)");
                return has_2px && has_solid && has_accent;
            }
            false
        }
        "outline-color" => {
            tokens.len() == 1
                && (tokens[0].eq_ignore_ascii_case("transparent")
                    || (allow_focus_accent && tokens[0] == "var(--af-v2-accent)"))
        }
        "outline-style" => tokens.len() == 1 && tokens[0].eq_ignore_ascii_case("none"),
        "outline-width" => tokens.len() == 1 && is_css_zero_length(tokens[0]),
        _ => true,
    }
}

fn css_outline_violations(css: &str) -> Vec<String> {
    let mut violations = Vec::new();
    for rule in parse_css_rules(css) {
        if !rule_touches_v2(&rule.selector) {
            continue;
        }
        if rule.at_rules.iter().any(|at| at.contains("forced-colors")) {
            continue;
        }
        for (line_no, property, value) in &rule.declarations {
            if !matches!(
                property.as_str(),
                "outline" | "outline-width" | "outline-style" | "outline-color"
            ) {
                continue;
            }
            let exempt = V2_OUTLINE_EXEMPTIONS
                .iter()
                .any(|(sel, prop, val)| rule.selector == *sel && property == prop && value == val);
            if !exempt && !is_allowed_v2_outline(&rule.selector, property, value) {
                violations.push(format!(
                    "[v2-outline-focus-only] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — UI v2 outlines may only be `none`/`0`/`transparent`, or `2px solid var(--af-v2-accent)` on selectors whose subject holds focus (`:focus`/`:focus-visible`/`:focus-within`) (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }
    violations
}

#[test]
fn v2_outlines_are_focus_or_none() {
    let css = strip_css_comments(&read_input_css());
    let violations = css_outline_violations(&css);
    assert!(
        violations.is_empty(),
        "UI v2 outline contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let rules = parse_css_rules(&css);
    for (sel, prop, val) in V2_OUTLINE_EXEMPTIONS {
        let matched = rules.iter().any(|rule| {
            rule.selector == *sel
                && rule
                    .declarations
                    .iter()
                    .any(|(_, p, v)| p == prop && v == val)
        });
        assert!(
            matched,
            "stale V2_OUTLINE_EXEMPTIONS entry `{sel}` -> `{prop}: {val}` no longer matches input.css"
        );
    }
}

const STREAMING_SHARED_BLOCK: (&str, &str) = (
    "/* === UI v2 shared additions (Streaming B1) === */",
    "/* === end UI v2 shared additions (Streaming B1) === */",
);

const STREAMING_PAGE_SECTIONS: [(&str, &str); 4] = [
    (
        "/* === Streaming v2: frame (B1) === */",
        "/* === end Streaming v2: frame (B1) === */",
    ),
    (
        "/* === Streaming v2: history & administration (B4) === */",
        "/* === end Streaming v2: history & administration (B4) === */",
    ),
    (
        "/* === Streaming v2: sessions & drawer (B2) === */",
        "/* === end Streaming v2: sessions & drawer (B2) === */",
    ),
    (
        "/* === Streaming v2: library, tasks, connections, trends (B3) === */",
        "/* === end Streaming v2: library, tasks, connections, trends (B3) === */",
    ),
];

/// Streaming page-section selectors that may name no Streaming class. Each entry
/// needs a reason next to it; there are none today.
const STREAMING_PAGE_SCOPE_EXCEPTIONS: [&str; 0] = [];

const STREAMING_SCOPE: &str = r#"[data-ui="v2"]:where(.af-streaming)"#;

/// Keeps another page's rule off Streaming without changing its specificity.
const STREAMING_EXCLUSION: &str = r#"[data-ui="v2"]:where(:not(.af-streaming))"#;

/// The approved Streaming shipped with the v1 stylesheet and the UI v2 foundation,
/// so other pages' CSS is checked from the end of the foundation to the end of the
/// file.
const UI_V2_FOUNDATION_END: &str = "/* === end UI v2 foundation (B1) === */";

/// The start of every page's shared-additions marker. Every selector in another
/// page's block must carry `STREAMING_EXCLUSION`, or require a class Streaming
/// cannot render (a block scoped to its own page).
const UI_V2_SHARED_ADDITIONS_PREFIX: &str = "/* === UI v2 shared additions (";

/// Shared-additions blocks that must exist, so renaming a marker cannot switch the
/// exclusion check off.
const OTHER_SHARED_BLOCKS: [&str; 2] = [
    "/* === UI v2 shared additions (Dashboard B1) === */",
    "/* === UI v2 shared additions (Svc/Mkt B1) === */",
];

/// Other pages' selectors that carry no exclusion and name no class of their own
/// page, with the reason each cannot reach Streaming.
const OTHER_PAGE_STREAMING_EXCEPTIONS: [(&str, &str); 3] = [
    (
        r#"[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"])"#,
        "FlowAI's frame: matches only while a FlowAI root is mounted, and FlowAI and Streaming never share the page",
    ),
    (
        r#"[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"]) > :not(#dashboard-content)"#,
        "FlowAI's frame: as above",
    ),
    (
        r#"#dashboard-content:has(> .af-flowai[data-ui="v2"])"#,
        "FlowAI's frame: as above",
    ),
];

/// Sources whose `af-*` class names can render on the Streaming page: the app
/// shell, the tab frame, Streaming's own modules and the shared UI components it
/// mounts. A class none of them contains cannot match there.
const STREAMING_RENDER_SOURCES: [&str; 11] = [
    "crates/af-web-app/src/lib.rs",
    "crates/af-web-app/src/shell.rs",
    "crates/af-web-app/src/tabs/mod.rs",
    "crates/af-web-app/src/tabs/busy.rs",
    "crates/af-web-app/src/tabs/l10n.rs",
    "crates/af-web-app/src/tabs/streaming",
    "crates/af-web-ui/src/lib.rs",
    "crates/af-web-ui/src/primitives.rs",
    "crates/af-web-ui/src/grid.rs",
    "crates/af-web-ui/src/charts.rs",
    "crates/af-web-ui/src/icons.rs",
];

/// Shared components left out of `STREAMING_RENDER_SOURCES` because Streaming
/// does not mount them. Mounting one means adding its file there.
const STREAMING_UNMOUNTED_COMPONENTS: [&str; 4] = [
    "AppTopologyMap",
    "TopologyModeSwitcher",
    "QrCodeSvg",
    "McBrowserCodeEditor",
];

/// The `af-*` class names that can render on the Streaming page: literal tokens,
/// and prefixes completed at runtime (`format!("af-grid-{…}")`).
struct StreamingRenderClasses {
    tokens: BTreeSet<String>,
    prefixes: BTreeSet<String>,
}

impl StreamingRenderClasses {
    fn from_sources<'a>(sources: impl IntoIterator<Item = &'a str>) -> Self {
        let mut tokens = BTreeSet::new();
        let mut prefixes = BTreeSet::new();
        for src in sources {
            let bytes = src.as_bytes();
            let mut start = 0;
            while let Some(offset) = src[start..].find("af-") {
                let at = start + offset;
                start = at + 3;
                if at > 0 && is_css_ident_char(bytes[at - 1]) {
                    continue;
                }
                let mut end = at + 3;
                while end < bytes.len() && is_css_ident_char(bytes[end]) {
                    end += 1;
                }
                let run = &src[at..end];
                if run.ends_with('-') && bytes.get(end) == Some(&b'{') {
                    prefixes.insert(run.to_string());
                }
                let token = run.trim_end_matches(['-', '_']);
                if token.len() > 3 {
                    tokens.insert(token.to_string());
                }
                start = end.max(start);
            }
        }
        Self { tokens, prefixes }
    }

    fn can_render(&self, class: &str) -> bool {
        !class.starts_with("af-")
            || is_streaming_class(class)
            || self.tokens.contains(class)
            || self
                .prefixes
                .iter()
                .any(|prefix| class.starts_with(prefix.as_str()))
    }
}

fn streaming_render_classes() -> StreamingRenderClasses {
    let root = frontend_rs_root();
    let mut files = Vec::new();
    for source in STREAMING_RENDER_SOURCES {
        let path = root.join(source);
        if path.is_dir() {
            collect_rs_files(&path, &mut files);
        } else {
            assert!(path.is_file(), "missing Streaming render source {source}");
            files.push(path);
        }
    }
    let texts: Vec<String> = files
        .iter()
        .map(|path| {
            fs::read_to_string(path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
        })
        .collect();
    for (path, text) in files.iter().zip(&texts) {
        for component in STREAMING_UNMOUNTED_COMPONENTS {
            assert!(
                !text.contains(component),
                "{} mounts `{component}`: add its af-web-ui source to STREAMING_RENDER_SOURCES",
                path.display()
            );
        }
    }
    // The exclusion sits on the `[data-ui="v2"]` compound, so it holds only while
    // the Streaming root is the one `data-ui` element on the page.
    let data_ui_attrs: Vec<String> = files
        .iter()
        .zip(&texts)
        .flat_map(|(path, text)| {
            text.lines()
                .filter(|line| !line.trim_start().starts_with("//") && line.contains("data-ui="))
                .map(move |line| format!("{}: {}", path.display(), line.trim()))
        })
        .collect();
    assert!(
        data_ui_attrs.len() == 1 && data_ui_attrs[0].contains("af-streaming"),
        "the Streaming root must be the only `data-ui` element its sources render: {data_ui_attrs:#?}"
    );
    StreamingRenderClasses::from_sources(texts.iter().map(String::as_str))
}

/// `.af-streaming` and the `.af-st-*` / `.af-streaming-*` classes.
fn is_streaming_class(class: &str) -> bool {
    class == "af-streaming" || class.starts_with("af-st-") || class.starts_with("af-streaming-")
}

/// The index of the `)` or `]` closing the group opened at `open`, skipping
/// strings, escapes and nested groups.
fn css_group_close(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0usize;
    let mut idx = open;
    let mut in_string: Option<u8> = None;
    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(quote) = in_string {
            if b == b'\\' {
                idx += 1;
            } else if b == quote {
                in_string = None;
            }
        } else {
            match b {
                b'\\' => idx += 1,
                b'"' | b'\'' => in_string = Some(b),
                b'(' | b'[' => depth += 1,
                b')' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return idx;
                    }
                }
                _ => {}
            }
        }
        idx += 1;
    }
    bytes.len().saturating_sub(1)
}

fn css_ident_end_bytes(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() {
        match bytes[idx] {
            b'\\' => idx += 2,
            b if is_css_ident_char(b) || b >= 0x80 => idx += 1,
            _ => break,
        }
    }
    idx.min(bytes.len())
}

/// A selector's compounds, each with the combinator to its right (`' '`, `'>'`,
/// `'+'` or `'~'`; `None` for the subject).
fn selector_compound_chain(sel: &str) -> Vec<(&str, Option<char>)> {
    let sel = sel.trim();
    let bytes = sel.as_bytes();
    let mut chain: Vec<(&str, Option<char>)> = Vec::new();
    let mut start = 0;
    let mut idx = 0;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' | b'[' => idx = css_group_close(bytes, idx) + 1,
            b'"' | b'\'' => {
                let quote = bytes[idx];
                idx += 1;
                while idx < bytes.len() && bytes[idx] != quote {
                    idx += if bytes[idx] == b'\\' { 2 } else { 1 };
                }
                idx += 1;
            }
            b'\\' => idx += 2,
            b' ' | b'\t' | b'\n' | b'>' | b'+' | b'~' => {
                let compound = &sel[start..idx];
                let mut combinator = ' ';
                while idx < bytes.len()
                    && matches!(bytes[idx], b' ' | b'\t' | b'\n' | b'>' | b'+' | b'~')
                {
                    if bytes[idx] != b' ' && bytes[idx] != b'\t' && bytes[idx] != b'\n' {
                        combinator = bytes[idx] as char;
                    }
                    idx += 1;
                }
                if !compound.is_empty() {
                    chain.push((compound, Some(combinator)));
                }
                start = idx;
            }
            _ => idx += 1,
        }
    }
    let idx = idx.min(bytes.len());
    if start < idx {
        chain.push((&sel[start..idx], None));
    }
    chain
}

/// The plain class names of a compound (outside every functional pseudo-class) and
/// its top-level functional pseudo-classes as (name, arguments).
fn compound_classes_and_functions(compound: &str) -> (Vec<&str>, Vec<(&str, &str)>) {
    let bytes = compound.as_bytes();
    let mut classes = Vec::new();
    let mut functions = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        match bytes[idx] {
            b'.' => {
                let end = css_ident_end_bytes(bytes, idx + 1);
                if end > idx + 1 {
                    classes.push(&compound[idx + 1..end]);
                }
                idx = end.max(idx + 1);
            }
            b'[' | b'(' => idx = css_group_close(bytes, idx) + 1,
            b':' => {
                let name_start = if bytes.get(idx + 1) == Some(&b':') {
                    idx + 2
                } else {
                    idx + 1
                };
                let name_end = css_ident_end_bytes(bytes, name_start);
                if bytes.get(name_end) == Some(&b'(') {
                    let close = css_group_close(bytes, name_end);
                    functions.push((
                        &compound[name_start..name_end],
                        &compound[name_end + 1..close.max(name_end + 1)],
                    ));
                    idx = close + 1;
                } else {
                    idx = name_end.max(idx + 1);
                }
            }
            b'\\' => idx += 2,
            _ => idx += 1,
        }
    }
    (classes, functions)
}

fn compound_requires_class(compound: &str, is_class: &dyn Fn(&str) -> bool) -> bool {
    let (classes, functions) = compound_classes_and_functions(compound);
    classes.iter().any(|class| is_class(class))
        || functions.iter().any(|(name, args)| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "is" | "where" | "matches" | "-webkit-any" | "-moz-any"
            ) && {
                let arms: Vec<&str> = split_top_level_commas(args)
                    .into_iter()
                    .map(str::trim)
                    .filter(|arm| !arm.is_empty())
                    .collect();
                !arms.is_empty()
                    && arms
                        .iter()
                        .all(|arm| selector_requires_class(arm, is_class))
            }
        })
}

/// True when `sel` can only match on an element that, or an ancestor of which,
/// carries a class accepted by `is_class`: the class is a plain simple selector of
/// the subject or of an ancestor compound, not inside `:not()` or `:has()`, and
/// inside `:is()`/`:where()` only when every arm requires it. Compounds before a
/// `+` or `~` combinator are siblings, not ancestors.
fn selector_requires_class(sel: &str, is_class: &dyn Fn(&str) -> bool) -> bool {
    selector_compound_chain(sel)
        .iter()
        .any(|(compound, right)| {
            !matches!(right, Some('+') | Some('~')) && compound_requires_class(compound, is_class)
        })
}

/// True when `[data-ui` appears inside a functional pseudo-class or a group, where
/// it would escape the compound checks below.
fn selector_nests_v2_attr(sel: &str) -> bool {
    let bytes = sel.as_bytes();
    let mut depth = 0usize;
    let mut idx = 0;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'[' if depth > 0 && sel[idx..].starts_with("[data-ui") => return true,
            _ => {}
        }
        idx += 1;
    }
    false
}

fn selector_v2_compounds(sel: &str) -> Vec<&str> {
    selector_compound_chain(sel)
        .into_iter()
        .map(|(compound, _)| compound)
        .filter(|compound| compound.contains(r#"[data-ui="v2"]"#))
        .collect()
}

/// True when every compound carrying `[data-ui="v2"]` is written
/// `[data-ui="v2"]:where(.af-streaming)`, so the rule only reaches the Streaming
/// page and keeps its specificity.
fn selector_is_streaming_scoped(sel: &str) -> bool {
    let v2_compounds = selector_v2_compounds(sel);
    !v2_compounds.is_empty()
        && !selector_nests_v2_attr(sel)
        && v2_compounds
            .iter()
            .all(|compound| compound.contains(STREAMING_SCOPE))
}

/// True when every compound carrying `[data-ui="v2"]` is written
/// `[data-ui="v2"]:where(:not(.af-streaming))`, so the rule never reaches the
/// Streaming page and keeps its specificity.
fn selector_excludes_streaming(sel: &str) -> bool {
    let v2_compounds = selector_v2_compounds(sel);
    !v2_compounds.is_empty()
        && !selector_nests_v2_attr(sel)
        && v2_compounds
            .iter()
            .all(|compound| compound.contains(STREAMING_EXCLUSION))
}

/// True when the selector can only match inside Streaming: `.af-streaming` or an
/// `.af-st-*` / `.af-streaming-*` class (or the scope) sits on the subject or an
/// ancestor; see `selector_requires_class`.
fn selector_names_streaming(sel: &str) -> bool {
    selector_requires_class(sel, &is_streaming_class)
}

/// Line ranges (1-based, inclusive) of every `start .. end` marker pair; panics
/// when a pair is missing, so renaming a marker cannot switch a guard off.
fn css_marker_range(raw_css: &str, start: &str, end: &str) -> (usize, usize) {
    let (block, first) = css_marker_block(raw_css, start, end);
    (first, first + block.matches('\n').count())
}

/// The raw CSS from `start` up to (not including) `end`, and the 1-based line of
/// `start`. Panics when a marker is missing.
fn css_marker_block<'a>(raw_css: &'a str, start: &str, end: &str) -> (&'a str, usize) {
    let from = raw_css
        .find(start)
        .unwrap_or_else(|| panic!("frontend-rs/styles/input.css is missing the marker `{start}`"));
    let to = raw_css[from..]
        .find(end)
        .map(|offset| from + offset)
        .unwrap_or_else(|| panic!("frontend-rs/styles/input.css is missing the marker `{end}`"));
    (
        &raw_css[from..to],
        raw_css[..from].matches('\n').count() + 1,
    )
}

/// Streaming's CSS must not reach other pages, and other pages' CSS must not reach
/// Streaming. Its unscoped shared-additions block once restyled FlowAI's approval
/// facts, row menu and picker; the Dashboard's shared block in turn changed
/// Streaming's callouts, empty states and KPI digits. The approved Streaming had
/// only the v1 stylesheet, the UI v2 foundation and its own sections.
#[test]
fn streaming_v2_css_is_scoped_to_streaming() {
    let raw_css = read_input_css();
    let violations = streaming_scope_violations(&raw_css, &streaming_render_classes());
    assert!(
        violations.is_empty(),
        "Streaming CSS scope violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let selectors: BTreeSet<String> = parse_css_rules(&strip_css_comments(&raw_css))
        .iter()
        .flat_map(|rule| {
            split_top_level_commas(&rule.selector)
                .into_iter()
                .map(|sel| sel.trim().to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    for (sel, _) in OTHER_PAGE_STREAMING_EXCEPTIONS {
        assert!(
            selectors.contains(sel),
            "stale OTHER_PAGE_STREAMING_EXCEPTIONS entry `{sel}`: remove it"
        );
    }
}

fn streaming_scope_violations(raw_css: &str, render: &StreamingRenderClasses) -> Vec<String> {
    let mut violations = Vec::new();

    let streaming_shared =
        css_marker_range(raw_css, STREAMING_SHARED_BLOCK.0, STREAMING_SHARED_BLOCK.1);
    let streaming_pages: Vec<(usize, usize)> = STREAMING_PAGE_SECTIONS
        .iter()
        .map(|(start, end)| css_marker_range(raw_css, start, end))
        .collect();
    let foundation_end = css_marker_line(raw_css, UI_V2_FOUNDATION_END).unwrap_or_else(|| {
        panic!("frontend-rs/styles/input.css is missing the marker `{UI_V2_FOUNDATION_END}`")
    });
    for start in OTHER_SHARED_BLOCKS {
        assert!(
            raw_css.contains(start),
            "frontend-rs/styles/input.css is missing the marker `{start}`"
        );
    }
    let other_shared: Vec<(String, (usize, usize))> = raw_css
        .lines()
        .filter_map(|line| {
            let name = line.trim().strip_prefix(UI_V2_SHARED_ADDITIONS_PREFIX)?;
            let name = name.strip_suffix(") === */")?;
            (line.trim() != STREAMING_SHARED_BLOCK.0).then(|| {
                let start = line.trim().to_string();
                let end = format!("/* === end UI v2 shared additions ({name}) === */");
                let range = css_marker_range(raw_css, &start, &end);
                (name.to_string(), range)
            })
        })
        .collect();

    let in_range = |line: usize, (start, end): (usize, usize)| line >= start && line <= end;
    let stripped = strip_css_comments(raw_css);
    let mut checked = [0usize; 3];
    for rule in parse_css_rules(&stripped) {
        if rule.nested || rule.at_rules.iter().any(|at| keyframes_name(at).is_some()) {
            continue;
        }
        let selectors = split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|sel| !sel.is_empty());
        for (sel, &line) in selectors.zip(&rule.selector_lines) {
            if in_range(line, streaming_shared) {
                checked[0] += 1;
                if sel.contains(":not(.af-streaming") {
                    violations.push(format!(
                        "[streaming-shared-scope] frontend-rs/styles/input.css:{line} `{sel}` carries the Streaming exclusion in Streaming's own shared-additions block; write `{STREAMING_SCOPE}` (see {DESIGN_DOC_REF})"
                    ));
                } else if !selector_is_streaming_scoped(sel) || !selector_names_streaming(sel) {
                    violations.push(format!(
                        "[streaming-shared-scope] frontend-rs/styles/input.css:{line} `{sel}` in the Streaming shared-additions block needs `{STREAMING_SCOPE}` on every `[data-ui=\"v2\"]` compound, outside any `:is()`/`:where()` list that also admits another page (see {DESIGN_DOC_REF})"
                    ));
                }
            } else if streaming_pages.iter().any(|&range| in_range(line, range)) {
                checked[1] += 1;
                if sel.contains(":not(.af-streaming") {
                    violations.push(format!(
                        "[streaming-page-scope] frontend-rs/styles/input.css:{line} `{sel}` carries the Streaming exclusion in a Streaming page section (see {DESIGN_DOC_REF})"
                    ));
                } else if !selector_names_streaming(sel)
                    && !STREAMING_PAGE_SCOPE_EXCEPTIONS.contains(&sel)
                {
                    violations.push(format!(
                        "[streaming-page-scope] frontend-rs/styles/input.css:{line} `{sel}` in a Streaming page section must carry `{STREAMING_SCOPE}` or name `.af-streaming` or an `.af-st-*` / `.af-streaming-*` class on its subject or an ancestor compound (not inside `:not()`, and inside `:is()`/`:where()` in every arm) (see {DESIGN_DOC_REF})"
                    ));
                }
            } else if line > foundation_end {
                checked[2] += 1;
                if let Some((name, _)) = other_shared
                    .iter()
                    .find(|(_, range)| in_range(line, *range))
                {
                    if !selector_excludes_streaming(sel)
                        && !selector_requires_class(sel, &|class: &str| !render.can_render(class))
                    {
                        violations.push(format!(
                            "[streaming-exclusion] frontend-rs/styles/input.css:{line} `{sel}` in `UI v2 shared additions ({name})` needs `{STREAMING_EXCLUSION}` on every `[data-ui=\"v2\"]` compound, or a class Streaming cannot render: Streaming was approved without other pages' shared rules (see {DESIGN_DOC_REF})"
                        ));
                    }
                } else if !selector_excludes_streaming(sel)
                    && !selector_requires_class(sel, &|class: &str| !render.can_render(class))
                    && !OTHER_PAGE_STREAMING_EXCEPTIONS
                        .iter()
                        .any(|(exception, _)| *exception == sel)
                {
                    violations.push(format!(
                        "[streaming-exclusion] frontend-rs/styles/input.css:{line} `{sel}` names no class of its own page that Streaming cannot render: add `{STREAMING_EXCLUSION}` on its `[data-ui=\"v2\"]` compound (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }
    for (count, what) in checked.iter().zip([
        "the Streaming shared-additions block",
        "the Streaming page sections",
        "other pages' CSS after the UI v2 foundation",
    ]) {
        if *count == 0 {
            violations.push(format!(
                "[streaming-scope-empty] no selectors found in {what}"
            ));
        }
    }

    violations
}

/// The Dashboard block, Streaming's shared block, a Streaming page section, a
/// FlowAI page section and the CSS after the last Streaming section, in that order.
type ScopeFixtureParts = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// The guard itself, on fixtures: each unscoped or unexcluded form below is
/// reported once, at its own line, and the scoped forms pass.
#[test]
fn streaming_scope_guard_reports_unscoped_rules() {
    let render = StreamingRenderClasses::from_sources([
        r#"class="af-btn af-v2-callout af-v2-facts af-details-link af-v2-btn""#,
        r#"format!("af-grid-{kind}")"#,
    ]);
    let fixture = |dashboard: &str,
                   streaming_shared: &str,
                   streaming_page: &str,
                   flowai: &str,
                   after: &str| {
        let mut css = format!(
            "/* === UI v2 foundation (B1) === */\n[data-ui=\"v2\"] .af-btn {{ color: red; }}\n{UI_V2_FOUNDATION_END}\n\
             /* === FlowAI v2: frame (B2) === */\n{flowai}\n/* === end FlowAI v2: frame (B2) === */\n\
             {}\n@layer components {{\n{dashboard}\n}}\n/* === end UI v2 shared additions (Dashboard B1) === */\n\
             {}\n[data-ui=\"v2\"]:where(:not(.af-streaming)) .af-v2-btn {{ color: red; }}\n/* === end UI v2 shared additions (Svc/Mkt B1) === */\n\
             {}\n@layer components {{\n{streaming_shared}\n}}\n{}\n",
            OTHER_SHARED_BLOCKS[0], OTHER_SHARED_BLOCKS[1], STREAMING_SHARED_BLOCK.0, STREAMING_SHARED_BLOCK.1
        );
        for (index, (start, end)) in STREAMING_PAGE_SECTIONS.iter().enumerate() {
            let body = if index == 0 {
                streaming_page
            } else {
                r#"[data-ui="v2"] .af-st-ok { color: red; }"#
            };
            css.push_str(&format!("{start}\n{body}\n{end}\n"));
        }
        css.push_str(after);
        css.push('\n');
        streaming_scope_violations(&css, &render)
    };
    let good = (
        r#"  [data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout { color: red; }"#,
        "  [data-ui=\"v2\"]:where(.af-streaming) .af-btn,\n  html[data-theme=\"light\"] [data-ui=\"v2\"]:where(.af-streaming) .af-btn { color: red; }\n  @keyframes af-v2-pulse { from { opacity: 0; } 50% { opacity: 1; } }",
        "html[data-touch-mode=\"true\"] [data-ui=\"v2\"]:where(.af-streaming) :is(.af-details-link, .af-st-issue-btn) { min-height: 44px; }\n[data-ui=\"v2\"] .af-st-card { &:hover { color: red; } }\n[data-ui=\"v2\"] :is(.af-st-a, .af-streaming-b) > p { color: red; }",
        "[data-ui=\"v2\"] .af-v2-convo-item { color: red; }\n[data-ui=\"v2\"]:where(:not(.af-streaming)) .af-v2-facts { color: red; }\n#dashboard-content:has(> .af-flowai[data-ui=\"v2\"]) { color: red; }\n[data-ui=\"v2\"] .af-grid-x .af-ov-kpi { color: red; }",
        r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn, [data-ui="v2"] .af-net-row { color: red; }"#,
    );
    let ok = fixture(good.0, good.1, good.2, good.3, good.4);
    assert!(ok.is_empty(), "scoped fixture must pass: {ok:#?}");

    let cases: [(&str, ScopeFixtureParts, &str); 11] = [
        (
            "an :is() arm without a Streaming class",
            (good.0, good.1, "html[data-touch-mode=\"true\"] [data-ui=\"v2\"] :is(\n  .af-details-link,\n  .af-st-issue-btn\n) { min-height: 44px; }", good.3, good.4),
            "[streaming-page-scope] frontend-rs/styles/input.css:26 ",
        ),
        (
            "a Streaming class only inside :not()",
            (good.0, good.1, r#"[data-ui="v2"] .af-v2-btn:not(.af-st-drawer-send) { color: red; }"#, good.3, good.4),
            "[streaming-page-scope] frontend-rs/styles/input.css:26 ",
        ),
        (
            "a Streaming class only on a sibling",
            (good.0, good.1, r#"[data-ui="v2"] .af-st-a + .af-v2-btn { color: red; }"#, good.3, good.4),
            "[streaming-page-scope] frontend-rs/styles/input.css:26 ",
        ),
        (
            "the exclusion in Streaming's shared block",
            (good.0, r#"  [data-ui="v2"]:where(:not(.af-streaming)) .af-btn { color: red; }"#, good.2, good.3, good.4),
            "[streaming-shared-scope] frontend-rs/styles/input.css:20 ",
        ),
        (
            "a mixed list in Streaming's shared block",
            (good.0, r#"  :is([data-ui="v2"]:where(.af-streaming), .af-flowai) .af-btn { color: red; }"#, good.2, good.3, good.4),
            "[streaming-shared-scope] frontend-rs/styles/input.css:20 ",
        ),
        (
            "the second selector of a multi-line list",
            (good.0, "  [data-ui=\"v2\"]:where(.af-streaming) .af-btn,\n  [data-ui=\"v2\"] .af-btn-primary { color: red; }", good.2, good.3, good.4),
            "[streaming-shared-scope] frontend-rs/styles/input.css:21 ",
        ),
        (
            "an unscoped rule after the last Streaming marker",
            (good.0, good.1, good.2, good.3, r#"[data-ui="v2"] .af-btn { color: red; }"#),
            "[streaming-exclusion] frontend-rs/styles/input.css:39 ",
        ),
        (
            "a removed exclusion in the Dashboard block",
            (r#"  [data-ui="v2"] .af-v2-callout { color: red; }"#, good.1, good.2, good.3, good.4),
            "[streaming-exclusion] frontend-rs/styles/input.css:12 ",
        ),
        (
            "a FlowAI page selector that names no FlowAI class",
            (good.0, good.1, good.2, r#"[data-ui="v2"] .af-v2-facts { color: red; }"#, good.4),
            "[streaming-exclusion] frontend-rs/styles/input.css:5 ",
        ),
        (
            "a non-af utility class selector without a Streaming exclusion",
            (good.0, good.1, good.2, r#"[data-ui="v2"] .text-slate-300 { color: red; }"#, good.4),
            "[streaming-exclusion] frontend-rs/styles/input.css:5 ",
        ),
        (
            "a non-af layout utility ancestor gating an .af-btn without a Streaming exclusion",
            (good.0, good.1, good.2, r#"[data-ui="v2"] .flex > .af-btn { color: red; }"#, good.4),
            "[streaming-exclusion] frontend-rs/styles/input.css:5 ",
        ),
    ];
    // A later page's shared block: scoped to its own page it passes, unscoped it does not.
    let new_block = |rule: &str| {
        format!(
            "/* === UI v2 shared additions (New B1) === */\n{rule} {{ color: red; }}\n/* === end UI v2 shared additions (New B1) === */"
        )
    };
    let scoped_block = new_block(
        "[data-ui=\"v2\"]:where(.af-newpage) .af-btn,\n[data-ui=\"v2\"].af-newpage .af-v2-callout",
    );
    let caught = fixture(good.0, good.1, good.2, good.3, &scoped_block);
    assert!(
        caught.is_empty(),
        "a positively scoped new shared block must pass: {caught:#?}"
    );
    for unscoped in [
        r#"[data-ui="v2"] .af-btn"#,
        r#"[data-ui="v2"] .af-v2-btn:not(.af-newpage)"#,
        r#"[data-ui="v2"]:is(.af-newpage, .af-streaming) .af-btn"#,
    ] {
        let caught = fixture(good.0, good.1, good.2, good.3, &new_block(unscoped));
        assert!(
            caught.len() == 1
                && caught[0].starts_with("[streaming-exclusion] frontend-rs/styles/input.css:40 ")
                && caught[0].contains("(New B1)"),
            "`{unscoped}` in a new shared block must fail: {caught:#?}"
        );
    }

    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(what, parts, expected)| {
            let caught = fixture(parts.0, parts.1, parts.2, parts.3, parts.4);
            (caught.len() != 1 || !caught[0].starts_with(expected))
                .then(|| format!("{what}: expected one `{expected}…`, got {caught:#?}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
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

    // Sibling combinators after `[data-ui="v2"]` target elements outside the v2 subtree.
    for leaked in [
        r#"[data-ui="v2"] ~ .af-section"#,
        r#"[data-ui="v2"] + .af-v2-chip"#,
        r#"[data-ui="v2"]~.af-section"#,
        r#"[data-ui="v2"]+.af-v2-chip"#,
        r#"[data-ui="v2"].af-flowai ~ .af-section"#,
        r#"html[data-theme="light"] [data-ui="v2"] + .af-section"#,
    ] {
        assert!(!is_v2_radius_selector(leaked), "radius allowed `{leaked}`");
        assert!(!is_v2_scoped_selector(leaked), "scope allowed `{leaked}`");
        assert!(!rule_is_v2_radius_scoped(leaked), "rule allowed `{leaked}`");
    }
    assert!(is_v2_radius_selector(
        r#"[data-ui="v2"] .af-v2-convo-item + .af-v2-convo-item"#
    ));
    assert!(is_v2_scoped_selector(
        r#"[data-ui="v2"] .af-v2-convo-item + .af-v2-convo-item"#
    ));
    assert!(!css_radius_violations(
        r#"[data-ui="v2"] ~ .af-section { border-radius: var(--af-radius-lg); }"#
    )
    .is_empty());

    // Streaming scope: the shared block needs `:where(.af-streaming)` on the v2
    // compound; page sections must name a Streaming class.
    assert!(selector_is_streaming_scoped(
        r#"[data-ui="v2"]:where(.af-streaming) .af-btn"#
    ));
    assert!(selector_is_streaming_scoped(
        r#"html[data-theme="light"] [data-ui="v2"]:where(.af-streaming) .af-v2-stack-seg"#
    ));
    assert!(selector_is_streaming_scoped(
        r#"[data-ui="v2"]:where(.af-streaming):where(html[data-theme="light"] *) .af-v2-dot[data-tone="ok"]"#
    ));
    assert!(!selector_is_streaming_scoped(r#"[data-ui="v2"] .af-btn"#));
    assert!(!selector_is_streaming_scoped(
        r#"[data-ui="v2"]:where(.af-overview) .af-v2-facts"#
    ));
    assert!(!selector_is_streaming_scoped(
        r#"[data-ui="v2"]:where(.af-streaming-x) .af-btn"#
    ));
    assert!(!selector_is_streaming_scoped(
        r#".af-streaming [data-ui="v2"] .af-btn"#
    ));
    assert!(!selector_is_streaming_scoped(".af-streaming .af-btn"));
    assert!(selector_names_streaming(
        r#"[data-ui="v2"].af-streaming .af-v2-panel"#
    ));
    assert!(selector_names_streaming(r#"[data-ui="v2"] .af-st-kpi"#));
    assert!(selector_names_streaming(
        r#"[data-ui="v2"] .af-streaming-drawer"#
    ));
    assert!(selector_names_streaming(
        r#"[data-ui="v2"]:where(.af-streaming) .af-drawer-body"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-drawer-body"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-section.af-v2-panel--pad"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-streamingx"#
    ));
    assert!(!selector_names_streaming(
        r#"html[data-touch-mode="true"] [data-ui="v2"] :is(.af-details-link, .af-st-issue-btn)"#
    ));
    assert!(selector_names_streaming(
        r#"html[data-touch-mode="true"] [data-ui="v2"]:where(.af-streaming) :is(.af-details-link, .af-st-issue-btn)"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-v2-btn:not(.af-st-drawer-send)"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-st-a ~ .af-v2-btn"#
    ));
    assert!(!selector_names_streaming(
        r#"[data-ui="v2"] .af-st-a + .af-v2-row > .af-v2-btn"#
    ));
    assert!(selector_excludes_streaming(
        r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-btn:where(:not(.af-flowai *, .af-overview *))"#
    ));
    assert!(!selector_excludes_streaming(r#"[data-ui="v2"] .af-btn"#));
    assert!(!selector_excludes_streaming(
        r#":is([data-ui="v2"]:where(:not(.af-streaming))) .af-btn"#
    ));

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
    // Svc/Mkt: the Outline footer divider, on `border-top-color` of `.af-svc-outline-foot` only.
    assert!(is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot"#,
        "border-top-color",
        "var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot, [data-ui="v2"] .af-v2-panel"#,
        "border-top-color",
        "var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot .af-v2-btn"#,
        "border-top-color",
        "var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-footer"#,
        "border-top-color",
        "var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot"#,
        "border-top",
        "1px solid var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot"#,
        "border-color",
        "var(--af-svc-outline-divider)"
    ));
    assert!(!is_allowed_v2_box_border(
        r#"[data-ui="v2"].af-svc-outline .af-svc-outline-foot"#,
        "border-left-color",
        "var(--af-svc-outline-divider)"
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
fn v2_outlines_enforce_focus_subject_and_allow_reset_or_transparent() {
    assert!(!css_outline_violations(
        r#"[data-ui="v2"] .af-v2-panel { outline: 1px solid var(--af-v2-border-strong); }"#
    )
    .is_empty());
    assert!(!css_outline_violations(
        r#"[data-ui="v2"] .af-v2-panel:focus-visible { outline: 2px solid var(--af-v2-border-strong); }"#
    )
    .is_empty());
    assert!(!css_outline_violations(
        r#"[data-ui="v2"]:focus-within .af-v2-panel { outline: 2px solid var(--af-v2-accent); }"#
    )
    .is_empty());
    assert!(!css_outline_violations(
        r#"[data-ui="v2"] .af-v2-panel { outline-color: var(--af-v2-accent); }"#
    )
    .is_empty());
    assert!(
        !css_outline_violations(r#"[data-ui="v2"] .af-v2-panel { outline-style: solid; }"#)
            .is_empty()
    );

    assert!(css_outline_violations(
        r#"[data-ui="v2"] .af-v2-panel:focus-visible { outline: 2px solid var(--af-v2-accent); }"#
    )
    .is_empty());
    assert!(css_outline_violations(
        r#"[data-ui="v2"] .af-v2-convo-item:has(> .af-v2-convo-btn:focus-visible) { outline: 2px solid var(--af-v2-accent); }"#
    )
    .is_empty());
    assert!(css_outline_violations(r#"[data-ui="v2"] .af-v2-input { outline: none; }"#).is_empty());
    assert!(css_outline_violations(r#"[data-ui="v2"] .af-v2-input { outline: 0; }"#).is_empty());
    assert!(css_outline_violations(
        r#"[data-ui="v2"] .af-v2-input:focus { outline: 2px solid transparent; }"#
    )
    .is_empty());
    assert!(css_outline_violations(
        r#"@media (forced-colors: active) { [data-ui="v2"] .af-v2-btn { outline: 1px solid ButtonText; } }"#
    )
    .is_empty());
}

#[test]
fn keyframe_steps_are_held_to_the_same_guards() {
    type Guard = fn(&str) -> Vec<String>;
    let negative: [(&str, Guard, &str); 7] = [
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
            "v2 keyframe outline",
            css_outline_violations,
            "@keyframes af-v2-pop { to { outline: 1px solid #f00; } }",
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

// === Svc/Mkt v2 shared contract tests (B1) ===

#[test]
fn v2_shared_additions_define_required_primitives_and_skins() {
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let mut violations = Vec::new();

    let required_shared_primitives = [
        ".af-v2-panel--pad",
        ".af-v2-section-head",
        ".af-v2-toolbar",
        ".af-v2-seg",
        ".af-v2-count",
        ".af-v2-facts",
        ".af-v2-rows",
        ".af-v2-row",
        ".af-v2-callout",
        ".af-v2-field",
        ".af-v2-select--inline",
        ".af-v2-check",
        ".af-v2-meter",
        ".af-v2-console",
        ".af-v2-empty",
        ".af-v2-logo",
        ".af-v2-logo-fallback",
        ".af-v2-code",
    ];
    let required_v2_skins = [
        ".af-tabs",
        ".af-menu",
        "dialog.af-modal",
        ".af-release-link",
        "progress",
    ];
    let mut found_primitives: BTreeSet<&str> = BTreeSet::new();
    let mut found_skins: BTreeSet<&str> = BTreeSet::new();

    for rule in &rules {
        let in_components = rule.at_rules.iter().any(|at| at == "@layer components");
        if !in_components {
            continue;
        }
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !is_v2_scoped_selector(sel) {
                continue;
            }
            for &prim in &required_shared_primitives {
                if line_has_token_boundary(sel, prim) {
                    found_primitives.insert(prim);
                }
            }
            for &skin in &required_v2_skins {
                if sel.contains(skin) {
                    found_skins.insert(skin);
                }
            }
        }
    }

    for &prim in &required_shared_primitives {
        if !found_primitives.contains(prim) {
            violations.push(format!(
                "[missing-v2-shared-primitive] frontend-rs/styles/input.css is missing `{prim}` under `[data-ui=\"v2\"]` inside `@layer components` (see {DESIGN_DOC_REF})"
            ));
        }
    }
    for &skin in &required_v2_skins {
        if !found_skins.contains(skin) {
            violations.push(format!(
                "[missing-v2-shared-skin] frontend-rs/styles/input.css is missing a `[data-ui=\"v2\"]` skin for `{skin}` inside `@layer components` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 shared additions contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

/// Extracts the full opening HTML tag (`<tag ...>`) containing `match_offset`
/// in a Rust Leptos `view!` source file, ignoring `=>` / `->` operators and
/// strings inside Rust attribute expressions.
fn extract_opening_tag_at(src: &str, match_offset: usize) -> Option<&str> {
    let before = &src[..match_offset];
    let tag_start = before.rfind('<')?;
    let bytes = src.as_bytes();
    let mut i = tag_start + 1;
    let mut brace_depth: usize = 0;
    let mut in_string: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_string = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_string = Some(b'"'),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'>' if brace_depth == 0 => {
                let prev = bytes[i - 1];
                if prev != b'=' && prev != b'-' {
                    return Some(&src[tag_start..=i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[test]
fn v2_count_badges_in_templates_are_aria_hidden() {
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let mut search_from = 0;
        while let Some(offset) = src[search_from..].find("af-v2-count") {
            let abs = search_from + offset;
            search_from = abs + "af-v2-count".len();
            let line_start = src[..abs].rfind('\n').map_or(0, |i| i + 1);
            let line_prefix = src[line_start..abs].trim_start();
            if line_prefix.starts_with("//") {
                continue;
            }
            let Some(tag) = extract_opening_tag_at(&src, abs) else {
                continue;
            };
            if !tag.contains("class=") {
                continue;
            }
            if !tag.contains(r#"aria-hidden="true""#) {
                let line_no = src[..abs].bytes().filter(|&b| b == b'\n').count() + 1;
                violations.push(format!(
                    "[v2-count-aria-hidden] frontend-rs/{rel}:{line_no} renders `.af-v2-count` without `aria-hidden=\"true\"` — decorative counts inside tabs and filter buttons must be aria-hidden so accessible names stay stable (see {DESIGN_DOC_REF})"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 count accessibility contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

const SVCMKT_V2_SECTION_MARKERS: &[(&str, &str, &str)] = &[
    (
        "UI v2 shared additions (Svc/Mkt B1)",
        "/* === UI v2 shared additions (Svc/Mkt B1) === */",
        "/* === end UI v2 shared additions (Svc/Mkt B1) === */",
    ),
    (
        "Services v2: dialogs (B3)",
        "/* === Services v2: dialogs (B3) === */",
        "/* === end Services v2: dialogs (B3) === */",
    ),
    (
        "Marketplace v2 (B4)",
        "/* === Marketplace v2 (B4) === */",
        "/* === end Marketplace v2 (B4) === */",
    ),
    (
        "Services v2: page and cards (B2)",
        "/* === Services v2: page and cards (B2) === */",
        "/* === end Services v2: page and cards (B2) === */",
    ),
];

fn check_svcmkt_v2_selector_scoping(raw_css: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let mut section_ranges: Vec<(&str, usize, usize)> = Vec::new();

    for &(name, start_marker, end_marker) in SVCMKT_V2_SECTION_MARKERS {
        let start_line = raw_css
            .lines()
            .enumerate()
            .find_map(|(idx, line)| (line.trim() == start_marker).then_some(idx + 1));
        let end_line = raw_css
            .lines()
            .enumerate()
            .find_map(|(idx, line)| (line.trim() == end_marker).then_some(idx + 1));
        match (start_line, end_line) {
            (Some(start), Some(end)) if start < end => section_ranges.push((name, start, end)),
            _ => violations.push(format!(
                "[v2-section-marker-missing] missing or malformed marker pair `{start_marker}` .. `{end_marker}` for `{name}`"
            )),
        }
    }

    let stripped = strip_css_comments(raw_css);
    for rule in parse_css_rules(&stripped) {
        let section_name = section_ranges.iter().find_map(|&(name, start, end)| {
            (rule.selector_line >= start && rule.selector_line <= end).then_some(name)
        });

        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let is_svcmkt_selector = sel.contains(".af-svc-") || sel.contains(".af-mkt-");
            if is_svcmkt_selector && !is_v2_scoped_selector(sel) {
                violations.push(format!(
                    "[v2-page-scope-leak] frontend-rs/styles/input.css:{} styles `{sel}` outside `[data-ui=\"v2\"]` — every `.af-svc-*` and `.af-mkt-*` selector must pass `is_v2_scoped_selector` (see {DESIGN_DOC_REF})",
                    rule.selector_line
                ));
            } else if let Some(name) = section_name {
                if !is_v2_scoped_selector(sel) {
                    violations.push(format!(
                        "[v2-section-scope-leak] frontend-rs/styles/input.css:{} inside `{name}` styles `{sel}` outside `[data-ui=\"v2\"]` — every selector between Svc/Mkt v2 markers must pass `is_v2_scoped_selector` (see {DESIGN_DOC_REF})",
                        rule.selector_line
                    ));
                }
            }
        }
    }

    violations
}

#[test]
fn svcmkt_v2_selectors_and_sections_are_scoped_to_data_ui_v2() {
    let violations = check_svcmkt_v2_selector_scoping(&read_input_css());
    assert!(
        violations.is_empty(),
        "Services & Marketplace UI v2 scoping contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn svcmkt_v2_scoping_guard_rejects_unscoped_rules_and_handles_nested_commas() {
    let valid_css = r#"
/* === UI v2 shared additions (Svc/Mkt B1) === */
@layer components {
  [data-ui="v2"] :is(.af-btn, .af-v2-btn):not(:disabled, [aria-disabled="true"]) {
    cursor: pointer;
  }
  html[data-theme="light"] [data-ui="v2"] .af-menu {
    background-color: var(--af-v2-surface-1);
  }
}
html[data-touch-mode="true"] [data-ui="v2"] .af-input {
  font-size: 16px;
}
/* === end UI v2 shared additions (Svc/Mkt B1) === */
/* === Services v2: dialogs (B3) === */
[data-ui="v2"].af-svc-logs { display: flex; }
/* === end Services v2: dialogs (B3) === */
/* === Marketplace v2 (B4) === */
[data-ui="v2"] .af-mkt-grid { display: grid; }
/* === end Marketplace v2 (B4) === */
/* === Services v2: page and cards (B2) === */
[data-ui="v2"] .af-svc-card { display: flex; }
/* === end Services v2: page and cards (B2) === */
"#;
    assert!(
        check_svcmkt_v2_selector_scoping(valid_css).is_empty(),
        "valid scoped CSS with nested :is()/:not() commas must pass"
    );

    let unscoped_css =
        format!("{valid_css}\n.af-svc-card {{ border: 0; }}\n.af-mkt-grid {{ gap: 12px; }}\n");
    let page_leaks = check_svcmkt_v2_selector_scoping(&unscoped_css);
    assert_eq!(page_leaks.len(), 2, "expected 2 page leaks: {page_leaks:?}");
    assert!(page_leaks.iter().any(|v| v.contains(".af-svc-card")));
    assert!(page_leaks.iter().any(|v| v.contains(".af-mkt-grid")));

    let section_leak_css = valid_css.replace(
        "/* === end UI v2 shared additions (Svc/Mkt B1) === */",
        "[data-ui=\"v2\"] .af-v2-btn, dialog.af-modal { border: 0; }\n/* === end UI v2 shared additions (Svc/Mkt B1) === */",
    );
    let section_leaks = check_svcmkt_v2_selector_scoping(&section_leak_css);
    assert_eq!(
        section_leaks.len(),
        1,
        "expected 1 section leak for dialog.af-modal: {section_leaks:?}"
    );
    assert!(section_leaks[0].contains("[v2-section-scope-leak]"));
    assert!(section_leaks[0].contains("dialog.af-modal"));

    // Confirm the guard catches a deliberately unscoped rule injected into a copy of the real input.css.
    let real_with_leak = read_input_css().replace(
        "/* === end UI v2 shared additions (Svc/Mkt B1) === */",
        ".af-modal-leak-sentinel { border: 0; }\n/* === end UI v2 shared additions (Svc/Mkt B1) === */",
    );
    let real_leaks = check_svcmkt_v2_selector_scoping(&real_with_leak);
    assert!(
        real_leaks
            .iter()
            .any(|v| v.contains("[v2-section-scope-leak]") && v.contains(".af-modal-leak-sentinel")),
        "guard must fail when an unscoped rule is injected into input.css: {real_leaks:?}"
    );
}

// --- Menu danger cascade and disabled ghost fill ---

fn css_matching_close(chars: &[char], open_idx: usize, open: char, close: char) -> usize {
    let mut depth: usize = 0;
    let mut in_string: Option<char> = None;
    let mut idx = open_idx;
    while idx < chars.len() {
        let ch = chars[idx];
        if let Some(quote) = in_string {
            if ch == '\\' {
                idx += 1;
            } else if ch == quote {
                in_string = None;
            }
        } else if ch == '"' || ch == '\'' {
            in_string = Some(ch);
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return idx;
            }
        }
        idx += 1;
    }
    chars.len().saturating_sub(1)
}

fn css_ident_end(chars: &[char], start: usize) -> usize {
    let mut idx = start;
    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '\\' {
            idx += 2;
        } else if ch.is_alphanumeric() || ch == '-' || ch == '_' || !ch.is_ascii() {
            idx += 1;
        } else {
            break;
        }
    }
    idx.min(chars.len())
}

/// Selectors Level 4 specificity `(ids, classes|attributes|pseudo-classes, types|pseudo-elements)`
/// of one complex selector. `:is()`, `:not()` and `:has()` take their most specific argument
/// (whether or not it matches), `:where()` counts zero, and the legacy one-colon pseudo-elements
/// count as types. Comparing the tuples orders rules the way the cascade does inside one layer.
fn css_selector_specificity(sel: &str) -> (u32, u32, u32) {
    let chars: Vec<char> = sel.trim().chars().collect();
    let mut spec = (0u32, 0u32, 0u32);
    let mut idx = 0;
    while idx < chars.len() {
        match chars[idx] {
            '#' => {
                spec.0 += 1;
                idx = css_ident_end(&chars, idx + 1);
            }
            '.' => {
                spec.1 += 1;
                idx = css_ident_end(&chars, idx + 1);
            }
            '[' => {
                spec.1 += 1;
                idx = css_matching_close(&chars, idx, '[', ']') + 1;
            }
            ':' => {
                let pseudo_element = chars.get(idx + 1) == Some(&':');
                let name_start = if pseudo_element { idx + 2 } else { idx + 1 };
                let name_end = css_ident_end(&chars, name_start);
                let name = chars[name_start..name_end]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase();
                let mut next = name_end;
                let mut args: Option<String> = None;
                if chars.get(name_end) == Some(&'(') {
                    let close = css_matching_close(&chars, name_end, '(', ')');
                    args = Some(chars[name_end + 1..close].iter().collect());
                    next = close + 1;
                }
                if pseudo_element
                    || matches!(
                        name.as_str(),
                        "before" | "after" | "first-line" | "first-letter"
                    )
                {
                    spec.2 += 1;
                } else if matches!(name.as_str(), "is" | "not" | "has" | "matches") {
                    let inner = args
                        .as_deref()
                        .map(|list| {
                            split_top_level_commas(list)
                                .into_iter()
                                .map(css_selector_specificity)
                                .max()
                                .unwrap_or((0, 0, 0))
                        })
                        .unwrap_or((0, 0, 0));
                    spec.0 += inner.0;
                    spec.1 += inner.1;
                    spec.2 += inner.2;
                } else if name != "where" {
                    spec.1 += 1;
                }
                idx = next;
            }
            ch if ch.is_alphabetic() || ch == '_' || ch == '-' => {
                spec.2 += 1;
                idx = css_ident_end(&chars, idx);
            }
            _ => idx += 1,
        }
    }
    spec
}

/// Returns the arguments of every top-level `:not(...)` in a selector, and the selector with those
/// groups removed (so state checks ignore negated states such as `:not(:disabled)`).
fn css_split_not_groups(sel: &str) -> (Vec<String>, String) {
    let chars: Vec<char> = sel.chars().collect();
    let mut groups = Vec::new();
    let mut rest = String::new();
    let mut idx = 0;
    while idx < chars.len() {
        if chars[idx..].starts_with(&[':', 'n', 'o', 't', '(']) {
            let open = idx + 4;
            let close = css_matching_close(&chars, open, '(', ')');
            groups.push(chars[open + 1..close].iter().collect::<String>());
            idx = close + 1;
        } else {
            rest.push(chars[idx]);
            idx += 1;
        }
    }
    (groups, rest)
}

fn css_selector_is_disabled_state(sel: &str) -> bool {
    let (_, positive) = css_split_not_groups(sel);
    positive.contains(":disabled") || positive.contains(r#"[aria-disabled="true"]"#)
}

fn css_selector_has_enabled_guard(sel: &str) -> bool {
    let (groups, _) = css_split_not_groups(sel);
    groups.iter().any(|g| g.contains(":disabled"))
        && groups
            .iter()
            .any(|g| g.contains(r#"[aria-disabled="true"]"#))
}

fn css_selector_interaction_state(sel: &str) -> &'static str {
    let (_, positive) = css_split_not_groups(sel);
    if positive.contains(":hover") {
        "hover"
    } else if positive.contains(":focus-visible") {
        "focus-visible"
    } else {
        "rest"
    }
}

fn css_selector_applies_in_theme(sel: &str, theme: &str) -> bool {
    let sel = sel.trim();
    if sel.starts_with(r#"html[data-theme="light"]"#) {
        theme == "light"
    } else if sel.starts_with(r#"html[data-theme="dark"]"#) {
        theme == "dark"
    } else {
        true
    }
}

fn css_rule_layer(rule: &CssRule) -> Option<String> {
    rule.at_rules
        .iter()
        .find(|at| at.starts_with("@layer"))
        .cloned()
}

fn css_rule_background(rule: &CssRule) -> Option<&str> {
    rule.declarations
        .iter()
        .rev()
        .find(|(_, prop, _)| prop == "background-color" || prop == "background")
        .map(|(_, _, value)| value.as_str())
}

/// One danger-tone selector hit: (specificity, selector, rule index, background value).
type DangerHit<'a> = ((u32, u32, u32), &'a str, usize, Option<&'a str>);

fn filter_danger_hits<'a>(hits: &[DangerHit<'a>], theme: &str, state: &str) -> Vec<DangerHit<'a>> {
    hits.iter()
        .filter(|(_, sel, _, _)| {
            css_selector_applies_in_theme(sel, theme)
                && css_selector_interaction_state(sel) == state
        })
        .copied()
        .collect()
}

/// A v2 selector that the shared-skin cascade checks judge. Settings' and Files' own page rules are
/// left out: the shared skins they guard never reach those pages (see
/// Selectors for the shared v2 skin and its page-scoped rules: excludes Files (McBrowser & File
/// Share), whose custom menu skin is tested separately under `MenuSkinScope::Files`. Settings'
/// menus are judged on their own by `MenuSkinScope::Settings`, while its buttons and callout ghosts
/// meet the shared disabled-button and callout-ghost contracts.
fn is_shared_skin_selector(sel: &str) -> bool {
    !sel.is_empty()
        && is_v2_scoped_selector(sel)
        && !css_selector_requires_class(sel, &|class| class == "af-settings")
        && !css_selector_requires_class(sel, &is_files_v2_class)
}

fn is_settings_v2_selector(sel: &str) -> bool {
    !sel.is_empty()
        && is_v2_scoped_selector(sel)
        && css_selector_requires_class(sel, &|class| class == "af-settings")
}

/// The menu skin a menu cascade check judges. The shared v2 menu skin never reaches Settings or
/// Files (it excludes them), and their menu rules never leave their own roots, so each skin is
/// checked against its own resting and generic rules rather than against another's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MenuSkinScope {
    /// Every v2 menu rule outside Settings and Files.
    Shared,
    /// Settings' own rules: selectors that require `.af-settings`.
    Settings,
    /// Files' (McBrowser and File Share) own rules: selectors that require a Files-only class.
    Files,
}

impl MenuSkinScope {
    const ALL: [MenuSkinScope; 3] = [
        MenuSkinScope::Shared,
        MenuSkinScope::Settings,
        MenuSkinScope::Files,
    ];

    fn admits(self, sel: &str) -> bool {
        match self {
            MenuSkinScope::Shared => is_shared_skin_selector(sel),
            MenuSkinScope::Settings => is_settings_v2_selector(sel),
            MenuSkinScope::Files => {
                !sel.is_empty()
                    && is_v2_scoped_selector(sel)
                    && css_selector_requires_class(sel, &is_files_v2_class)
            }
        }
    }

    /// Inserted after a violation's tag, so the tags stay the same for every scope.
    fn label(self) -> &'static str {
        match self {
            MenuSkinScope::Shared => "",
            MenuSkinScope::Settings => "(Settings) ",
            MenuSkinScope::Files => "(Files) ",
        }
    }
}

/// True when the selector's subject is a direct child of `.af-menu`, judged on the positive part so
/// an exclusion such as `:where(:not(.af-menu > *))` does not read as a menu item.
fn css_selector_targets_menu_item(sel: &str) -> bool {
    let positive = css_split_not_groups(sel).1;
    positive.contains(".af-menu >") || positive.contains(".af-menu>")
}

/// True when the selector excludes menu items, `:not(.af-menu > *)` (inside a `:where()` or not).
fn css_selector_excludes_menu_items(sel: &str) -> bool {
    css_split_not_groups(sel)
        .0
        .iter()
        .any(|group| group.contains(".af-menu"))
}

/// Inside `[data-ui="v2"] .af-menu`, a danger item is a rose label on a transparent row;
/// the tint shows only on hover and focus-visible, and a disabled danger item looks like any other
/// disabled item. An earlier revision broke this twice through specificity: the generic tonal
/// `.af-btn[data-tone="danger"]:not(:disabled):not([aria-disabled="true"])` fill (0,5,0) beat the
/// (0,4,0) menu reset, and an unguarded light-theme danger colour (0,5,1) beat the (0,4,0)
/// `:disabled` rule. This check fails on either shape, for the shared skin and for Files' own.
fn check_v2_menu_danger_cascade(css: &str) -> Vec<String> {
    MenuSkinScope::ALL
        .into_iter()
        .flat_map(|scope| check_v2_menu_danger_cascade_in(css, scope))
        .collect()
}

fn check_v2_menu_danger_cascade_in(css: &str, scope: MenuSkinScope) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let rules = parse_css_rules(&stripped);
    let mut violations = Vec::new();
    let label = scope.label();

    let mut generic: Vec<DangerHit> = Vec::new();
    let mut menu: Vec<DangerHit> = Vec::new();

    for (rule_idx, rule) in rules.iter().enumerate() {
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| scope.admits(s))
        {
            if !sel.contains(r#"[data-tone="danger"]"#) {
                continue;
            }
            let is_menu = css_selector_targets_menu_item(sel);
            if is_menu
                && !css_selector_is_disabled_state(sel)
                && !css_selector_has_enabled_guard(sel)
            {
                violations.push(format!(
                    "[v2-menu-danger-unguarded] {label}frontend-rs/styles/input.css:{} `{sel}` styles a menu danger item without `:not(:disabled)` and `:not([aria-disabled=\"true\"])`, so it can outrank the disabled menu-item rule",
                    rule.selector_line
                ));
            }
            let subject = selector_subject(sel);
            if !subject.contains(r#"[data-tone="danger"]"#) || css_selector_is_disabled_state(sel) {
                continue;
            }
            let Some(background) = css_rule_background(rule) else {
                continue;
            };
            let hit = (
                css_selector_specificity(sel),
                sel,
                rule_idx,
                Some(background),
            );
            if is_menu {
                if css_selector_interaction_state(sel) == "rest" && background != "transparent" {
                    violations.push(format!(
                        "[v2-menu-danger-filled-at-rest] {label}frontend-rs/styles/input.css:{} `{sel}` paints `{background}` on a menu danger item at rest; it must be `transparent`",
                        rule.selector_line
                    ));
                }
                menu.push(hit);
            } else if subject.contains(".af-btn")
                && !sel.contains("[data-confirm")
                && !css_selector_excludes_menu_items(sel)
            {
                // A generic fill that excludes menu items (`:where(:not(.af-menu > *))`) cannot reach them.
                generic.push(hit);
            }
        }
    }

    for theme in ["dark", "light"] {
        for state in ["rest", "hover", "focus-visible"] {
            let generic_hits = filter_danger_hits(&generic, theme, state);
            let menu_hits = filter_danger_hits(&menu, theme, state);
            for (g_spec, g_sel, g_idx, _) in &generic_hits {
                let g_layer = css_rule_layer(&rules[*g_idx]);
                let winner = menu_hits.iter().find(|(m_spec, _, m_idx, _)| {
                    let m_layer = css_rule_layer(&rules[*m_idx]);
                    let layer_ok = m_layer.is_none() || m_layer == g_layer;
                    layer_ok && (*m_spec > *g_spec || (m_spec == g_spec && m_idx > g_idx))
                });
                if winner.is_none() {
                    violations.push(format!(
                        "[v2-menu-danger-loses] {label}({theme}, {state}) frontend-rs/styles/input.css:{} generic `{g_sel}` {g_spec:?} outranks every `.af-menu` danger background rule for that state ({:?}); a menu danger item would take the generic tonal fill",
                        rules[*g_idx].selector_line,
                        menu_hits
                            .iter()
                            .map(|(spec, sel, _, _)| format!("{sel} {spec:?}"))
                            .collect::<Vec<_>>()
                    ));
                }
            }
        }
    }

    violations
}

#[test]
fn v2_menu_danger_items_are_transparent_at_rest_and_outrank_the_generic_danger_fill() {
    // The specificity calculator itself.
    assert_eq!(
        css_selector_specificity(r#"[data-ui="v2"] .af-menu"#),
        (0, 2, 0)
    );
    assert_eq!(
        css_selector_specificity(
            r#"[data-ui="v2"] .af-btn[data-tone="danger"]:not(:disabled):not([aria-disabled="true"])"#
        ),
        (0, 5, 0)
    );
    assert_eq!(
        css_selector_specificity(
            r#"html[data-theme="light"] [data-ui="v2"] .af-menu > :is(.af-btn, .af-btn-primary, a, button)[data-tone="danger"]"#
        ),
        (0, 5, 1)
    );
    assert_eq!(
        css_selector_specificity(
            r#"[data-ui="v2"] :is(.af-v2-check input[type="checkbox"], .af-btn):focus-visible"#
        ),
        (0, 4, 1)
    );
    assert_eq!(
        css_selector_specificity(":where(.a, #b) p::before"),
        (0, 0, 2)
    );
    assert_eq!(css_selector_specificity("#x .y:has(> a:hover)"), (1, 2, 1));

    let violations = check_v2_menu_danger_cascade(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 menu danger cascade violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    // The earlier regression shape must fail: an unguarded (0,4,0) menu reset against the guarded
    // (0,5,0) tonal fill, plus an unguarded light-theme danger colour.
    let earlier_shape = r#"
@layer components {
  [data-ui="v2"] .af-btn[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]) {
    background-color: var(--af-v2-bad-tint);
  }
  [data-ui="v2"] .af-menu > :is(.af-btn, a, button)[data-tone="danger"] {
    background-color: transparent;
  }
  html[data-theme="light"] [data-ui="v2"] .af-menu > :is(.af-btn, a, button)[data-tone="danger"] {
    color: var(--af-status-bad);
  }
}
"#;
    let caught = check_v2_menu_danger_cascade(earlier_shape);
    assert!(
        caught.iter().any(|v| v.contains("[v2-menu-danger-loses]")),
        "guard must catch the earlier specificity inversion: {caught:?}"
    );
    assert!(
        caught
            .iter()
            .any(|v| v.contains("[v2-menu-danger-unguarded]")),
        "guard must catch unguarded menu danger rules: {caught:?}"
    );

    // A menu rule that wins but paints a tint at rest also fails.
    let tinted_at_rest = earlier_shape.replace(
        r#"[data-ui="v2"] .af-menu > :is(.af-btn, a, button)[data-tone="danger"] {
    background-color: transparent;"#,
        r#"[data-ui="v2"] .af-menu > :is(.af-btn, a, button)[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]) {
    background-color: var(--af-v2-bad-tint);"#,
    );
    let caught = check_v2_menu_danger_cascade(&tinted_at_rest);
    assert!(
        caught
            .iter()
            .any(|v| v.contains("[v2-menu-danger-filled-at-rest]")),
        "guard must catch a menu danger tint at rest: {caught:?}"
    );

    // An unlayered generic fill beats any layered menu reset regardless of specificity.
    let unlayered_generic = r#"
[data-ui="v2"] .af-btn[data-tone="danger"] { background-color: var(--af-v2-bad-tint); }
@layer components {
  [data-ui="v2"] .af-menu > :is(.af-btn, a, button)[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]) {
    background-color: transparent;
  }
}
"#;
    let caught = check_v2_menu_danger_cascade(unlayered_generic);
    assert!(
        caught.iter().any(|v| v.contains("[v2-menu-danger-loses]")),
        "guard must treat an unlayered generic fill as winning: {caught:?}"
    );
}

/// Ghost buttons are filled app-wide, and a disabled ghost keeps
/// a faint fill like the disabled secondary, so a button never jumps between filled and empty as its
/// state changes. Flags any v2 disabled-state button rule (outside menus, whose rows are transparent
/// by design) that drops the fill to `transparent`/`none`.
fn check_v2_disabled_buttons_keep_fill(css: &str) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let mut violations = Vec::new();
    for rule in parse_css_rules(&stripped) {
        let Some(background) = css_rule_background(&rule) else {
            continue;
        };
        if !(background == "transparent" || background == "none") {
            continue;
        }
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| is_shared_skin_selector(s) || is_settings_v2_selector(s))
        {
            let subject = selector_subject(sel);
            let is_button = subject.contains(".af-btn") || subject.contains(".af-v2-btn");
            if is_button && !sel.contains(".af-menu") && css_selector_is_disabled_state(sel) {
                violations.push(format!(
                    "[v2-disabled-button-unfilled] frontend-rs/styles/input.css:{} `{sel}` drops a disabled button to `{background}`; a disabled ghost/secondary keeps the surface-2 fill",
                    rule.selector_line
                ));
            }
        }
    }
    violations
}

#[test]
fn v2_disabled_ghost_buttons_keep_a_faint_fill() {
    let violations = check_v2_disabled_buttons_keep_fill(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 disabled-button fill violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let earlier_shape = r#"
@layer components {
  [data-ui="v2"] .af-v2-btn[data-variant="ghost"]:disabled,
  [data-ui="v2"] .af-v2-btn[data-variant="ghost"][aria-disabled="true"] {
    background-color: transparent;
  }
  [data-ui="v2"] .af-menu > :is(.af-btn, a, button):disabled {
    background-color: transparent;
  }
  [data-ui="v2"] .af-btn[data-variant="ghost"]:not(:disabled) {
    background-color: transparent;
  }
}
"#;
    let caught = check_v2_disabled_buttons_keep_fill(earlier_shape);
    assert_eq!(
        caught.len(),
        2,
        "only the two disabled ghost selectors may be flagged (menu rows and enabled states are exempt): {caught:?}"
    );
}

/// v2-scoped custom properties that may hold a disallowed border token, as exact
/// (selector, property, value) declarations, each with the reason that sanctions it.
/// `v2_boxes_use_subtle_lines` only sees literal `border*` values, so a heavy token routed through a
/// custom property would otherwise pass silently.
const SVCMKT_V2_HEAVY_CUSTOM_PROPERTY_ALLOW_LIST: &[(&str, &str, &str, &str)] = &[
    (
        r#"[data-ui="v2"].af-svc-outline"#,
        "--af-svc-outline-divider",
        "var(--af-v2-border-default)",
        "OutlineManagerAccess footer divider on the dark v1 Network host (--af-surface-overlay #111624), where border-subtle vanishes; v2 dialog and light hosts reset it to border-subtle",
    ),
    (
        r#"[data-ui="v2"].af-svc-outline"#,
        "--af-svc-outline-ctrl-hover",
        "var(--af-v2-border-default)",
        "hover fill (background-color, not a border) one step above --af-svc-outline-ctrl-bg on the dark v1 Network host; v2 dialog and light hosts reset it to surface-3",
    ),
    (
        r#"[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit))"#,
        "--af-chart-hover-stroke",
        "var(--af-v2-border-strong)",
        "Dashboard chart token bridge: the dashed SVG hover crosshair of AreaChart / TimeSparkline (an SVG `stroke`, not a box border)",
    ),
    (
        r#"[data-ui="v2"]:where(.af-streaming) .af-chart"#,
        "--af-chart-hover-stroke",
        "var(--af-v2-border-strong)",
        "Streaming's TelemetryChart token bridge: the same dashed SVG hover crosshair (an SVG `stroke`, not a box border)",
    ),
];

/// The heavy border tokens a v2 custom property may not carry unless it is
/// allow-listed. FlowAI's `v2_boxes_use_subtle_lines` now uses a colour
/// allow-list (`ALLOWED_V2_BOX_BORDER_COLORS`) and no longer defines the old
/// `DISALLOWED_V2_BOX_BORDER_TOKENS`, so this guard keeps its own copy of it.
const SVCMKT_V2_HEAVY_BORDER_TOKENS: &[&str] = &[
    "var(--af-v2-border-strong)",
    "var(--af-v2-border-default)",
    "var(--af-border-control)",
    "var(--af-border-overlay)",
];

fn check_v2_heavy_custom_properties(css: &str) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let mut violations = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    for rule in parse_css_rules(&stripped) {
        if !rule_touches_v2(&rule.selector) {
            continue;
        }
        let selectors: Vec<&str> = split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .collect();
        for (line_no, property, value) in &rule.declarations {
            if !property.starts_with("--")
                || !SVCMKT_V2_HEAVY_BORDER_TOKENS
                    .iter()
                    .any(|token| value.contains(token))
            {
                continue;
            }
            let allowed = SVCMKT_V2_HEAVY_CUSTOM_PROPERTY_ALLOW_LIST.iter().position(
                |(sel, prop, val, _)| {
                    selectors.len() == 1 && selectors[0] == *sel && property == prop && value == val
                },
            );
            match allowed {
                Some(idx) => used.push(idx),
                None => violations.push(format!(
                    "[v2-heavy-custom-property] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — a v2 custom property may not carry --af-v2-border-strong/-default, --af-border-control or --af-border-overlay unless it is listed with its reason in SVCMKT_V2_HEAVY_CUSTOM_PROPERTY_ALLOW_LIST (see {DESIGN_DOC_REF})",
                    rule.selector
                )),
            }
        }
    }
    for (idx, (sel, prop, val, reason)) in SVCMKT_V2_HEAVY_CUSTOM_PROPERTY_ALLOW_LIST
        .iter()
        .enumerate()
    {
        if !used.contains(&idx) {
            violations.push(format!(
                "[v2-heavy-custom-property-stale] allow-list entry `{sel} {{ {prop}: {val} }}` ({reason}) no longer matches input.css; remove or update it"
            ));
        }
    }
    violations
}

#[test]
fn svcmkt_v2_heavy_custom_properties_are_allow_listed() {
    let violations = check_v2_heavy_custom_properties(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 heavy custom-property violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let fixture = r#"
[data-ui="v2"].af-svc-outline {
  --af-svc-outline-ctrl-hover: var(--af-v2-border-default);
  --af-svc-outline-divider: var(--af-v2-border-default);
}
[data-ui="v2"] .af-mkt-card { --af-mkt-edge: var(--af-v2-border-strong); }
[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) { --af-chart-hover-stroke: var(--af-v2-border-strong); }
[data-ui="v2"]:where(.af-streaming) .af-chart { --af-chart-hover-stroke: var(--af-v2-border-strong); }
:root { --af-v2-border-default: #1f2937; }
"#;
    let caught = check_v2_heavy_custom_properties(fixture);
    assert_eq!(
        caught.len(),
        1,
        "only the unlisted v2 property fails: {caught:?}"
    );
    assert!(caught[0].contains("--af-mkt-edge"));

    // Same property, different selector or value: not covered by the allow-list.
    let moved = fixture.replace(
        r#"[data-ui="v2"].af-svc-outline {"#,
        r#"[data-ui="v2"] .af-svc-card {"#,
    );
    let caught = check_v2_heavy_custom_properties(&moved);
    assert!(
        caught
            .iter()
            .filter(|v| v.contains("[v2-heavy-custom-property]"))
            .count()
            == 3
            && caught
                .iter()
                .filter(|v| v.contains("[v2-heavy-custom-property-stale]"))
                .count()
                == 2,
        "moved declarations must fail and leave both entries stale: {caught:?}"
    );
}

// --- Open "⋯" trigger, ghosts in callouts, one Cancel skin ---

/// True when a rule sits directly in `@layer components` with no `@media`/`@supports` gate, so it
/// applies for every pointer and theme.
fn css_rule_is_unconditional_component(rule: &CssRule) -> bool {
    rule.at_rules.iter().any(|at| at == "@layer components")
        && !rule
            .at_rules
            .iter()
            .any(|at| at.starts_with("@media") || at.starts_with("@supports"))
}

fn css_is_unfilled_background(value: &str) -> bool {
    matches!(value.trim(), "transparent" | "none" | "initial" | "unset")
}

/// While its popover is open, the `ActionMenu` trigger keeps the hover fill. The
/// markup states nothing (no `aria-expanded`), so the hook is the native popover state on the
/// trigger's next sibling, `:has(+ .af-menu:popover-open)`. The open rule must apply on every
/// pointer (not only inside the fine-pointer hover block), paint a real fill, and outrank the
/// transparent resting trigger. A page may also hook the open state higher up, on the anchor
/// (`.af-menu-anchor:has(> .af-menu:popover-open) > .af-menu-trigger`): that is an open rule too and
/// must paint a real fill, but it covers only its own scope, so it neither satisfies the required
/// sibling hook nor raises the specificity the resting rules are compared with.
///
/// The shared skin and Files' own skin are checked separately, each against its own resting rules.
/// Files' pass is stricter: every Files resting trigger needs its own open rule (the same selector
/// plus the open hook) that outranks it, and it runs only when Files styles the trigger at all.
fn check_v2_menu_trigger_open_state(css: &str) -> Vec<String> {
    MenuSkinScope::ALL
        .into_iter()
        .flat_map(|scope| check_v2_menu_trigger_open_state_in(css, scope))
        .collect()
}

fn check_v2_menu_trigger_open_state_in(css: &str, scope: MenuSkinScope) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let mut violations = Vec::new();
    let label = scope.label();
    let mut rest: Vec<((u32, u32, u32), String)> = Vec::new();
    let mut open: Vec<((u32, u32, u32), String, usize)> = Vec::new();
    for rule in parse_css_rules(&stripped) {
        if !css_rule_is_unconditional_component(&rule) {
            continue;
        }
        let Some(background) = css_rule_background(&rule) else {
            continue;
        };
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            // Each skin against its own rules: shared, Settings, and Files never mix.
            .filter(|s| scope.admits(s))
        {
            let subject = selector_subject(sel);
            // Only a positive `.af-menu-trigger` makes the trigger the subject; `:not(.af-menu-trigger)` does not.
            if !line_has_token_boundary(&css_split_not_groups(subject).1, ".af-menu-trigger") {
                continue;
            }
            let is_open = subject.contains(":popover-open");
            // The positive part of the whole selector, so `:not(:has(…:popover-open))` stays a resting rule.
            let hooked_above = !is_open && css_split_not_groups(sel).1.contains(":popover-open");
            if is_open {
                if !subject.contains(":has(+ .af-menu") {
                    violations.push(format!(
                        "[v2-menu-trigger-open-hook] {label}frontend-rs/styles/input.css:{} `{sel}` must reach the menu as the trigger's next sibling (`:has(+ .af-menu:popover-open)`), as ActionMenu renders it",
                        rule.selector_line
                    ));
                } else if css_is_unfilled_background(background) {
                    violations.push(format!(
                        "[v2-menu-trigger-open-unfilled] {label}frontend-rs/styles/input.css:{} `{sel}` paints `{background}`; the open trigger keeps the hover fill",
                        rule.selector_line
                    ));
                } else {
                    open.push((
                        css_selector_specificity(sel),
                        sel.to_string(),
                        rule.selector_line,
                    ));
                }
            } else if hooked_above {
                if css_is_unfilled_background(background) && !css_selector_is_disabled_state(sel) {
                    violations.push(format!(
                        "[v2-menu-trigger-open-unfilled] {label}frontend-rs/styles/input.css:{} `{sel}` paints `{background}`; the open trigger keeps the hover fill",
                        rule.selector_line
                    ));
                }
            } else if css_selector_interaction_state(sel) == "rest"
                && !subject.contains("aria-expanded")
                && !css_selector_is_disabled_state(sel)
            {
                rest.push((css_selector_specificity(sel), sel.to_string()));
            }
        }
    }
    if matches!(scope, MenuSkinScope::Settings | MenuSkinScope::Files) {
        // Settings and Files are checked only for their own trigger rules; each resting rule
        // needs an open rule of its own (its selector plus the hook) that outranks it.
        for (spec, sel) in &rest {
            let own_open = open
                .iter()
                .filter(|(_, open_sel, _)| open_sel.starts_with(sel.as_str()))
                .max_by_key(|(open_spec, _, _)| *open_spec);
            match own_open {
                None => violations.push(format!(
                    "[v2-menu-trigger-open-missing] {label}no unconditional `{sel}:has(+ .af-menu:popover-open)` rule paints a fill: this \"⋯\" trigger stays bare while its menu is open"
                )),
                Some((best, best_sel, line)) if spec >= best => violations.push(format!(
                    "[v2-menu-trigger-open-loses] {label}frontend-rs/styles/input.css:{line} `{best_sel}` {best:?} does not outrank the resting trigger `{sel}` {spec:?}"
                )),
                Some(_) => {}
            }
        }
        return violations;
    }
    if open.is_empty() && violations.is_empty() {
        violations.push(
            "[v2-menu-trigger-open-missing] no unconditional `[data-ui=\"v2\"] .af-menu-trigger:has(+ .af-menu:popover-open)` rule paints a fill: the \"⋯\" trigger stays bare while its menu is open".to_string(),
        );
    }
    if let Some((best, best_sel, line)) = open.iter().max_by_key(|(spec, _, _)| *spec) {
        for (spec, sel) in &rest {
            if spec >= best {
                violations.push(format!(
                    "[v2-menu-trigger-open-loses] frontend-rs/styles/input.css:{line} `{best_sel}` {best:?} does not outrank the resting trigger `{sel}` {spec:?}"
                ));
            }
        }
    }
    violations
}

/// The `:has(+ .af-menu…)` hook only works while `ActionMenu` renders the popover as the element
/// immediately after the trigger button.
fn check_action_menu_popover_follows_trigger(src: &str) -> Option<String> {
    let body = &src[src.find("pub fn ActionMenu(")?..];
    let trigger = body.find("af-menu-trigger")?;
    let after_trigger = &body[trigger..];
    let close = after_trigger.find("</button>")? + "</button>".len();
    let next = after_trigger[close..].trim_start();
    if !next.starts_with("<div") {
        return Some(format!(
            "ActionMenu: the element after the trigger button is `{}`, not the popover `<div …class=\"af-popover af-menu\">`",
            next.chars().take(40).collect::<String>()
        ));
    }
    let tag_end = next.find('>').unwrap_or(next.len());
    let tag = &next[..tag_end];
    if !(tag.contains("popover=") && tag.contains("af-menu")) {
        return Some(format!(
            "ActionMenu: the trigger's next sibling `{}` is not the `[popover].af-menu`",
            tag.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }
    None
}

#[test]
fn v2_menu_trigger_shows_its_open_state() {
    let violations = check_v2_menu_trigger_open_state(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 menu-trigger open-state violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let primitives = frontend_rs_root().join("crates/af-web-ui/src/primitives.rs");
    let src = fs::read_to_string(&primitives)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", primitives.display()));
    assert_eq!(
        check_action_menu_popover_follows_trigger(&src),
        None,
        "{}",
        primitives.display()
    );

    // Earlier shape: the only open hook is `[aria-expanded]`, which ActionMenu never emits.
    let aria_expanded_only = r#"
@layer components {
  [data-ui="v2"] .af-menu-trigger { background-color: transparent; }
  [data-ui="v2"] .af-menu-trigger[aria-expanded="true"] { background-color: var(--af-v2-surface-2); }
}
"#;
    let caught = check_v2_menu_trigger_open_state(aria_expanded_only);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-missing]"),
        "{caught:?}"
    );
    // An open-state rule hooked on the anchor is not a resting trigger; a heavy resting rule still is.
    let anchor_hooked = r#"
@layer components {
  [data-ui="v2"] .af-menu-trigger:has(+ .af-menu:popover-open) { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"].af-page .af-menu-anchor:has(> .af-menu:popover-open) > .af-menu-trigger { background-color: var(--af-v2-surface-2); }
}
"#;
    assert!(check_v2_menu_trigger_open_state(anchor_hooked).is_empty());
    // An anchor-hooked rule is an open rule, so it may not leave the trigger bare.
    let anchor_hooked_unfilled = anchor_hooked.replace(
        "\n}\n",
        "\n  [data-ui=\"v2\"] .af-svc-card-foot .af-menu-anchor:has(> .af-menu:popover-open) > .af-menu-trigger.af-btn { background-color: transparent; }\n}\n",
    );
    let caught = check_v2_menu_trigger_open_state(&anchor_hooked_unfilled);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-unfilled]"),
        "{caught:?}"
    );
    // It does not stand in for the sibling hook either.
    let anchor_only = r#"
@layer components {
  [data-ui="v2"].af-page .af-menu-anchor:has(> .af-menu:popover-open) > .af-menu-trigger { background-color: var(--af-v2-surface-2); }
}
"#;
    let caught = check_v2_menu_trigger_open_state(anchor_only);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-missing]"),
        "{caught:?}"
    );
    for heavy_rest in [
        r#"[data-ui="v2"].af-page .af-menu-anchor > .af-menu-trigger"#,
        r#"[data-ui="v2"].af-page .af-menu-anchor:not(:has(> .af-menu:popover-open)) > .af-menu-trigger"#,
    ] {
        let css = anchor_hooked.replace(
            "\n}\n",
            &format!("\n  {heavy_rest} {{ background-color: transparent; }}\n}}\n"),
        );
        let caught = check_v2_menu_trigger_open_state(&css);
        assert!(
            caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-loses]"),
            "{heavy_rest}: {caught:?}"
        );
    }
    // Open state only on fine pointers: still missing on touch.
    let hover_only = r#"
@layer components {
  [data-ui="v2"] .af-menu-trigger { background-color: transparent; }
  @media (hover: hover) and (pointer: fine) {
    [data-ui="v2"] .af-menu-trigger:has(+ .af-menu:popover-open) { background-color: var(--af-v2-surface-2); }
  }
}
"#;
    let caught = check_v2_menu_trigger_open_state(hover_only);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-missing]"),
        "{caught:?}"
    );
    // Outranked by a later, more specific resting rule.
    let loses = r#"
@layer components {
  [data-ui="v2"] .af-menu-trigger:has(+ .af-menu:popover-open) { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"] .af-svc-card-foot .af-menu-anchor > .af-menu-trigger.af-btn { background-color: transparent; }
}
"#;
    let caught = check_v2_menu_trigger_open_state(loses);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-loses]"),
        "{caught:?}"
    );

    let moved = "pub fn ActionMenu(\n  <button class=\"af-btn af-menu-trigger\"></button>\n  <span class=\"sep\"></span>\n  <div popover=\"auto\" class=\"af-popover af-menu\"></div>";
    assert!(check_action_menu_popover_follows_trigger(moved).is_some());
}

/// Inside a tone callout a neutral (ghost/secondary) button gets a fill that
/// steps off the tone-soft callout instead of the page's surface-2 patch. It must not turn tonal,
/// neutral-button skin (`is_shared_skin_selector` and `is_settings_v2_selector`). Every rest-state
/// `.af-v2-callout … .af-btn:not([data-tone])` fill must step off the callout rather than using a
/// surface token or tint, must keep its fill when disabled, and must outrank every page-level
/// neutral button fill in its own scope.
fn check_v2_callout_neutral_buttons(css: &str) -> Vec<String> {
    [
        ("", is_shared_skin_selector as fn(&str) -> bool, true),
        (
            "(Settings) ",
            is_settings_v2_selector as fn(&str) -> bool,
            false,
        ),
    ]
    .into_iter()
    .flat_map(|(label, admit, require_present)| {
        check_v2_callout_neutral_buttons_in(css, label, admit, require_present)
    })
    .collect()
}

fn check_v2_callout_neutral_buttons_in(
    css: &str,
    label: &str,
    admit: fn(&str) -> bool,
    require_present: bool,
) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let mut violations = Vec::new();
    let mut ours: Vec<((u32, u32, u32), String, usize)> = Vec::new();
    let mut competitors: Vec<((u32, u32, u32), String, usize)> = Vec::new();
    let page_fills = [
        "var(--af-v2-surface-1)",
        "var(--af-v2-surface-2)",
        "var(--af-v2-surface-3)",
    ];
    for rule in parse_css_rules(&stripped) {
        if !css_rule_is_unconditional_component(&rule) {
            continue;
        }
        let Some(background) = css_rule_background(&rule) else {
            continue;
        };
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| admit(s))
        {
            let subject = selector_subject(sel);
            // Judge the subject by its positive part, so `:not(.af-btn-primary)` and
            // `:not(.af-menu-trigger)` exclusions do not read as primary or trigger buttons.
            let positive = css_split_not_groups(subject).1;
            let neutral_button = (line_has_token_boundary(&positive, ".af-v2-btn")
                || line_has_token_boundary(&positive, ".af-btn"))
                && !positive.contains("[data-tone")
                && !positive.contains("aria-pressed")
                && !positive.contains("-primary")
                && !positive.contains(".af-menu-trigger");
            if !neutral_button || css_selector_interaction_state(sel) != "rest" {
                continue;
            }
            let in_callout = sel.contains(".af-v2-callout");
            if in_callout {
                if !subject.contains(":not([data-tone])") {
                    violations.push(format!(
                        "[v2-callout-ghost-tonal] {label}frontend-rs/styles/input.css:{} `{sel}` must exclude tonal buttons with `:not([data-tone])`",
                        rule.selector_line
                    ));
                } else if css_is_unfilled_background(background)
                    || page_fills.contains(&background.trim())
                    || background.contains("-tint")
                {
                    violations.push(format!(
                        "[v2-callout-ghost-fill] {label}frontend-rs/styles/input.css:{} `{sel}` paints `{background}`; a ghost inside a callout needs a fill that steps off the callout, neither a page surface nor a tonal tint",
                        rule.selector_line
                    ));
                } else if css_selector_has_enabled_guard(sel) {
                    violations.push(format!(
                        "[v2-callout-ghost-disabled] {label}frontend-rs/styles/input.css:{} `{sel}` is guarded to enabled buttons; the disabled ghost must keep the same fill",
                        rule.selector_line
                    ));
                } else {
                    ours.push((
                        css_selector_specificity(sel),
                        sel.to_string(),
                        rule.selector_line,
                    ));
                }
            } else if !(sel.contains(".af-notice")
                || sel.contains(".af-menu")
                || sel.contains("dialog")
                || sel.contains(".af-modal")
                || sel.contains(".af-drawer"))
            {
                competitors.push((
                    css_selector_specificity(sel),
                    sel.to_string(),
                    rule.selector_line,
                ));
            }
        }
    }
    let Some((best, best_sel, best_line)) = ours.iter().max_by_key(|(spec, _, _)| *spec) else {
        if violations.is_empty() && (require_present || !competitors.is_empty()) {
            violations.push(format!("[v2-callout-ghost-missing] {label}no `[data-ui=\"v2\"] .af-v2-callout … .af-v2-btn:not([data-tone])` rule gives neutral buttons in a callout their own fill"));
        }
        return violations;
    };
    for (spec, sel, line) in &competitors {
        if spec >= best {
            violations.push(format!(
                "[v2-callout-ghost-loses] {label}frontend-rs/styles/input.css:{line} `{sel}` {spec:?} outranks or ties the callout ghost fill `{best_sel}` (line {best_line}) {best:?}"
            ));
        }
    }
    violations
}

#[test]
fn v2_ghost_buttons_inside_callouts_step_off_the_callout() {
    let violations = check_v2_callout_neutral_buttons(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 callout ghost violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let base = r#"
@layer components {
  [data-ui="v2"] .af-v2-btn { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"] .af-v2-btn:disabled { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"] .af-v2-btn-primary { background-color: var(--af-v2-accent-strong); }
  CALLOUT
}
"#;
    let good = base.replace(
        "CALLOUT",
        r#"[data-ui="v2"] :is(.af-v2-callout, .af-notice) :is(.af-v2-btn, .af-btn):not([data-tone]):not(.af-btn-primary) { background-color: var(--af-v2-callout-ghost); }"#,
    );
    assert!(check_v2_callout_neutral_buttons(&good).is_empty());
    // Earlier shape: no callout rule at all.
    let caught = check_v2_callout_neutral_buttons(&base.replace("CALLOUT", ""));
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-callout-ghost-missing]"),
        "{caught:?}"
    );
    // The callout ghost turned into a danger button.
    let tonal = good.replace("var(--af-v2-callout-ghost)", "var(--af-v2-bad-tint)");
    assert!(check_v2_callout_neutral_buttons(&tonal)
        .iter()
        .any(|v| v.contains("[v2-callout-ghost-fill]")));
    // Enabled-only: a disabled Retry would fall back to the surface-2 patch.
    let guarded = good.replace(
        ":not(.af-btn-primary) {",
        r#":not(.af-btn-primary):not(:disabled):not([aria-disabled="true"]) {"#,
    );
    assert!(check_v2_callout_neutral_buttons(&guarded)
        .iter()
        .any(|v| v.contains("[v2-callout-ghost-disabled]")));
    // A page rule that outranks it.
    let outranked = base.replace(
        "CALLOUT",
        r#"[data-ui="v2"] .af-v2-callout .af-v2-btn:not([data-tone]) { background-color: var(--af-v2-callout-ghost); }
  [data-ui="v2"].af-services .af-page-body .af-v2-btn.af-v2-btn--sm { background-color: var(--af-v2-surface-2); }"#,
    );
    assert!(
        check_v2_callout_neutral_buttons(&outranked)
            .iter()
            .any(|v| v.contains("[v2-callout-ghost-loses]")),
        "{:?}",
        check_v2_callout_neutral_buttons(&outranked)
    );
}

/// The shared `l10n::ConfirmDialog` Cancel carries `data-variant="ghost"`, so the one
/// `.af-btn[data-variant="ghost"]` skin serves it and the Marketplace confirm alike, and the old
/// positional `.af-actions-end > .af-btn:first-child` override is gone. No v1 rule reads
/// `data-variant`, so the attribute is invisible on v1 pages.
fn check_confirm_cancel_single_skin(css: &str, confirm_src: &str) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let mut violations = Vec::new();
    let mut ghost_skin = false;
    for rule in parse_css_rules(&stripped) {
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sel.contains("data-variant") && !is_v2_scoped_selector(sel) {
                violations.push(format!(
                    "[confirm-cancel-v1-leak] frontend-rs/styles/input.css:{} `{sel}` reads `data-variant` outside `[data-ui=\"v2\"]`; v1 confirms would change",
                    rule.selector_line
                ));
            }
            if !is_v2_scoped_selector(sel) || css_rule_background(&rule).is_none() {
                continue;
            }
            if sel.contains(".af-actions-end > .af-btn:first-child") {
                violations.push(format!(
                    "[confirm-cancel-duplicate-skin] frontend-rs/styles/input.css:{} `{sel}` re-skins the ConfirmDialog Cancel by position; use the shared ghost skin",
                    rule.selector_line
                ));
            }
            if css_selector_interaction_state(sel) == "rest"
                && selector_subject(sel).replace(SVCMKT_V2_FLOWAI_GUARD, "")
                    == r#".af-btn[data-variant="ghost"]"#
            {
                ghost_skin = true;
            }
        }
    }
    if !ghost_skin {
        violations.push(
            "[confirm-cancel-ghost-skin-missing] no `[data-ui=\"v2\"] .af-btn[data-variant=\"ghost\"]` rest fill".to_string(),
        );
    }
    let cancel = confirm_src
        .find("pub fn ConfirmDialog(")
        .map(|start| &confirm_src[start..])
        .and_then(|body| {
            let label = body.find(r#"tt(context, "Cancel")"#)?;
            let open = body[..label].rfind("<button")?;
            Some(&body[open..label])
        });
    match cancel {
        Some(tag) if tag.contains(r#"data-variant="ghost""#) => {}
        Some(_) => violations.push(
            "[confirm-cancel-not-ghost] l10n::ConfirmDialog's Cancel button lacks `data-variant=\"ghost\"`".to_string(),
        ),
        None => violations.push(
            "[confirm-cancel-not-found] could not find the Cancel button in l10n::ConfirmDialog".to_string(),
        ),
    }
    violations
}

#[test]
fn confirm_dialog_cancel_uses_the_shared_ghost_skin() {
    let l10n = frontend_rs_root().join("crates/af-web-app/src/tabs/l10n.rs");
    let src = fs::read_to_string(&l10n)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", l10n.display()));
    let violations = check_confirm_cancel_single_skin(&read_input_css(), &src);
    assert!(
        violations.is_empty(),
        "ConfirmDialog Cancel skin violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let earlier_css = r#"
@layer components {
  [data-ui="v2"] .af-btn[data-variant="ghost"] { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"] dialog.af-modal > .af-actions-end > .af-btn:first-child:not([data-tone]) { background-color: var(--af-v2-surface-2); }
  .af-modal .af-btn[data-variant="ghost"] { background-color: transparent; }
}
"#;
    let earlier_src = "pub fn ConfirmDialog(\n <button type=\"button\" class=\"af-btn\" data-af-autofocus=\"true\">\n {move || tt(context, \"Cancel\")}";
    let caught = check_confirm_cancel_single_skin(earlier_css, earlier_src);
    for tag in [
        "[confirm-cancel-duplicate-skin]",
        "[confirm-cancel-v1-leak]",
        "[confirm-cancel-not-ghost]",
    ] {
        assert!(caught.iter().any(|v| v.contains(tag)), "{tag}: {caught:?}");
    }
    assert_eq!(caught.len(), 3, "{caught:?}");
}

/// Streaming's `.af-btn[data-variant="ghost"]` skin carries `:where(:not(.af-actions-end > *))` so
/// the shared `ConfirmDialog` Cancel button keeps its approved Streaming v2 `.af-btn` styling.
fn streaming_confirm_cancel_exemption_violations(raw_css: &str) -> Vec<String> {
    let (block, block_start) =
        css_marker_block(raw_css, STREAMING_SHARED_BLOCK.0, STREAMING_SHARED_BLOCK.1);
    let stripped = strip_css_comments(block);
    let mut violations = Vec::new();
    let mut found_exempted_rule = false;
    for rule in parse_css_rules(&stripped) {
        if rule.nested {
            continue;
        }
        for (sel, &rel_line) in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .zip(&rule.selector_lines)
        {
            if !sel.contains(r#"data-variant="ghost""#) || !line_has_token_boundary(sel, ".af-btn")
            {
                continue;
            }
            let line = block_start + rel_line - 1;
            if sel.contains(":where(:not(.af-actions-end > *))") {
                found_exempted_rule = true;
            } else {
                violations.push(format!(
                    "[streaming-confirm-cancel-exemption] frontend-rs/styles/input.css:{line} `{sel}` must carry `:where(:not(.af-actions-end > *))` so shared ConfirmDialog Cancel keeps Streaming's approved look"
                ));
            }
        }
    }
    if !found_exempted_rule {
        violations.push(
            "[streaming-confirm-cancel-exemption-missing] missing `[data-ui=\"v2\"]:where(.af-streaming) .af-btn[data-variant=\"ghost\"]:where(:not(.af-actions-end > *))` in Streaming B1".to_string(),
        );
    }
    violations
}

#[test]
fn streaming_confirm_dialog_cancel_keeps_exemption() {
    let violations = streaming_confirm_cancel_exemption_violations(&read_input_css());
    assert!(
        violations.is_empty(),
        "Streaming ConfirmDialog Cancel exemption violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );

    let without_exemption = format!(
        "{}\n@layer components {{\n  [data-ui=\"v2\"]:where(.af-streaming) .af-btn[data-variant=\"ghost\"] {{ color: var(--af-fg-secondary); }}\n}}\n{}",
        STREAMING_SHARED_BLOCK.0, STREAMING_SHARED_BLOCK.1
    );
    let caught = streaming_confirm_cancel_exemption_violations(&without_exemption);
    assert!(
        caught
            .iter()
            .any(|v| v.contains("[streaming-confirm-cancel-exemption]"))
            && caught
                .iter()
                .any(|v| v.contains("[streaming-confirm-cancel-exemption-missing]")),
        "dropping the ConfirmDialog exemption must fail: {caught:#?}"
    );
}

// --- FlowAI guard: generic skins in the shared section never reach FlowAI ---

/// The zero-specificity guard every rule in the Svc/Mkt shared section carries on its subject
/// compound. `:where` keeps cascade outcomes against the page sections unchanged, and a complex
/// `:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)` on the subject cannot be
/// satisfied by some other `[data-ui="v2"]` ancestor. It keeps the generic skins off the signed-off
/// v2 pages: FlowAI, the Dashboard (Overview), Network, Cluster, Settings, Files (McBrowser and File Share),
/// Users, Quotas and Audit.
const SVCMKT_V2_FLOWAI_GUARD: &str =
    ":where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))";
const FLOWAI_PAGE_CSS_END_MARKER: &str = "/* === end FlowAI v2 (B3) === */";

fn css_marker_line(raw_css: &str, marker: &str) -> Option<usize> {
    raw_css
        .lines()
        .enumerate()
        .find_map(|(idx, line)| (line.trim() == marker).then_some(idx + 1))
}

/// Every selector in "UI v2 shared additions (Svc/Mkt B1)" must carry `SVCMKT_V2_FLOWAI_GUARD` on its
/// subject compound (before any pseudo-element), may not mention `.af-flowai`, `.af-overview`,
/// `.af-network`, `.af-cluster`, `.af-settings`, `.af-files`, `.af-users`, `.af-quotas` or `.af-audit` any other way, and the section must stay after FlowAI's page CSS: both define `[data-ui="v2"] .af-v2-facts` at equal
/// specificity, and Services' fact grid relies on ours coming later.
fn check_svcmkt_shared_section_flowai_guard(raw_css: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let (name, start_marker, end_marker) = SVCMKT_V2_SECTION_MARKERS[0];
    let (Some(start), Some(end)) = (
        css_marker_line(raw_css, start_marker),
        css_marker_line(raw_css, end_marker),
    ) else {
        return vec![format!(
            "[v2-flowai-guard-section-missing] missing marker pair `{start_marker}` .. `{end_marker}`"
        )];
    };
    if let Some(flowai_end) = css_marker_line(raw_css, FLOWAI_PAGE_CSS_END_MARKER) {
        if start < flowai_end {
            violations.push(format!(
                "[v2-flowai-guard-section-order] `{name}` (line {start}) must come after FlowAI's page CSS (line {flowai_end}); FlowAI's unscoped `.af-v2-facts` would otherwise collapse the Services fact grid"
            ));
        }
    }

    let stripped = strip_css_comments(raw_css);
    let mut checked = 0usize;
    for rule in parse_css_rules(&stripped) {
        if rule.selector_line < start || rule.selector_line > end {
            continue;
        }
        if rule.at_rules.iter().any(|at| at.contains("keyframes")) {
            continue;
        }
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with(":root"))
        {
            checked += 1;
            let line = rule.selector_line;
            let unguarded = sel.replace(SVCMKT_V2_FLOWAI_GUARD, "");
            if [
                "af-flowai",
                "af-overview",
                "af-network",
                "af-cluster",
                "af-settings",
                "af-files",
                "af-users",
                "af-quotas",
                "af-audit",
            ]
            .iter()
            .any(|page| unguarded.contains(page))
            {
                violations.push(format!(
                    "[v2-flowai-guard-form] frontend-rs/styles/input.css:{line} `{sel}` names `.af-flowai`, `.af-overview`, `.af-network`, `.af-cluster`, `.af-settings`, `.af-files`, `.af-users`, `.af-quotas` or `.af-audit` outside the zero-specificity guard `{SVCMKT_V2_FLOWAI_GUARD}` (a bare `:not(…)` changes specificity; an ancestor `[data-ui=\"v2\"]:not(.af-flowai)` is satisfied by any other v2 ancestor)"
                ));
                continue;
            }
            let subject = selector_subject(sel);
            match subject.find(SVCMKT_V2_FLOWAI_GUARD) {
                None => violations.push(format!(
                    "[v2-flowai-guard-missing] frontend-rs/styles/input.css:{line} `{sel}` can match inside `.af-flowai`, `.af-overview`, `.af-network`, `.af-cluster`, `.af-settings`, `.af-files`, `.af-users`, `.af-quotas` or `.af-audit`: add `{SVCMKT_V2_FLOWAI_GUARD}` to its subject compound"
                )),
                Some(at) => {
                    if subject.find("::").is_some_and(|pe| pe < at) {
                        violations.push(format!(
                            "[v2-flowai-guard-after-pseudo-element] frontend-rs/styles/input.css:{line} `{sel}` puts the guard after a pseudo-element, which invalidates the rule"
                        ));
                    }
                }
            }
        }
    }
    if checked == 0 {
        violations.push(format!(
            "[v2-flowai-guard-section-empty] no selectors found in `{name}`"
        ));
    }
    violations
}

#[test]
fn svcmkt_shared_section_skins_never_reach_flowai() {
    let violations = check_svcmkt_shared_section_flowai_guard(&read_input_css());
    assert!(
        violations.is_empty(),
        "FlowAI guard violations in the Svc/Mkt shared section ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn svcmkt_flowai_guard_check_rejects_unguarded_and_misplaced_guards() {
    let wrap = |body: &str| {
        format!(
            "/* === end FlowAI v2 (B3) === */\n/* === UI v2 shared additions (Svc/Mkt B1) === */\n@layer components {{\n{body}\n}}\n/* === end UI v2 shared additions (Svc/Mkt B1) === */\n"
        )
    };
    let good = wrap(
        r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { gap: 7px; }
  [data-ui="v2"] .af-v2-seg:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))::-webkit-scrollbar { display: none; }
  html[data-touch-mode="true"] [data-ui="v2"] :is(
    .af-btn,
    .af-menu > button
  ):where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { min-height: 44px; }
  @media (hover: hover) and (pointer: fine) {
    [data-ui="v2"] .af-menu > .af-btn:not(:disabled):hover:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { color: red; }
  }"#,
    );
    let ok = check_svcmkt_shared_section_flowai_guard(&good);
    assert!(ok.is_empty(), "guarded fixture must pass: {ok:?}");

    let cases = [
        (
            r#"  [data-ui="v2"] .af-menu { min-width: 224px; }"#,
            "[v2-flowai-guard-missing]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)), [data-ui="v2"] .af-btn-primary { gap: 7px; }"#,
            "[v2-flowai-guard-missing]",
        ),
        (
            r#"  [data-ui="v2"]:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) .af-v2-facts { display: grid; }"#,
            "[v2-flowai-guard-missing]",
        ),
        (
            r#"  [data-ui="v2"]:not(.af-flowai) .af-empty { padding: 48px 16px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:not(.af-flowai *) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-v2-seg::-webkit-scrollbar:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { display: none; }"#,
            "[v2-flowai-guard-after-pseudo-element]",
        ),
        // The FlowAI-only guard no longer suffices: the skin would still reach the Overview.
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *)):not(.af-overview *) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"]:not(.af-overview) .af-v2-facts:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { display: grid; }"#,
            "[v2-flowai-guard-form]",
        ),
        // The two-page guard no longer suffices either: the skin would still reach Network and Cluster.
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ), // The five-page guard no longer suffices: the skin would still reach Files.
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        // Files' six-page guard no longer suffices: the skin would still reach Users, Quotas and Audit.
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
        (
            r#"  [data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *, .af-files *, .af-users *, .af-quotas *)) { gap: 7px; }"#,
            "[v2-flowai-guard-form]",
        ),
    ];
    for (body, tag) in cases {
        let caught = check_svcmkt_shared_section_flowai_guard(&wrap(body));
        assert!(
            caught.len() == 1 && caught[0].contains(tag),
            "{tag} expected for `{body}`: {caught:?}"
        );
    }

    let moved_before_flowai = good.replace("/* === end FlowAI v2 (B3) === */\n", "")
        + "/* === end FlowAI v2 (B3) === */\n";
    let caught = check_svcmkt_shared_section_flowai_guard(&moved_before_flowai);
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-flowai-guard-section-order]"),
        "{caught:?}"
    );
}

// --- UI v2 Network & Cluster guards (NC) ---

/// The Network & Cluster page sections of `input.css`. Their table and tile rules never
/// take the shared left rules, which the runtime audit also forbids on these pages
/// (`allowDashboardLeftRules: false`).
const NC_PAGE_SECTION_MARKERS: [(&str, &str); 6] = [
    (
        "/* === UI v2 data primitives (NC-B1) === */",
        "/* === end UI v2 data primitives (NC-B1) === */",
    ),
    (
        "/* === UI v2 skin for shared primitives (NC-B1) === */",
        "/* === end UI v2 skin for shared primitives (NC-B1) === */",
    ),
    (
        "/* === Network v2: frame, summary, WireGuard, diagnostics (NC-B2) === */",
        "/* === end Network v2: frame, summary, WireGuard, diagnostics (NC-B2) === */",
    ),
    (
        "/* === Network v2: Tailscale, external access, Outline (NC-B3) === */",
        "/* === end Network v2: Tailscale, external access, Outline (NC-B3) === */",
    ),
    (
        "/* === Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
        "/* === end Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
    ),
    (
        "/* === Cluster v2: transcoding, grants, storage (NC-B5) === */",
        "/* === end Cluster v2: transcoding, grants, storage (NC-B5) === */",
    ),
];

/// 1-based inclusive line ranges of `NC_PAGE_SECTION_MARKERS` in `raw_css`.
fn nc_page_section_line_ranges(raw_css: &str) -> Vec<(usize, usize)> {
    let line_of = |marker: &str| {
        raw_css
            .lines()
            .position(|line| line.trim() == marker)
            .map(|idx| idx + 1)
            .unwrap_or_else(|| {
                panic!("frontend-rs/styles/input.css is missing `{marker}` (see {DESIGN_DOC_REF})")
            })
    };
    NC_PAGE_SECTION_MARKERS
        .iter()
        .map(|&(start_marker, end_marker)| {
            let (start, end) = (line_of(start_marker), line_of(end_marker));
            assert!(
                start < end,
                "`{start_marker}` must come before `{end_marker}` (see {DESIGN_DOC_REF})"
            );
            (start, end)
        })
        .collect()
}

fn is_allowed_v2_table_or_tile_border(
    property: &str,
    value: &str,
    allow_shared_left_rules: bool,
) -> bool {
    let is_border_line = (property == "border" || property.starts_with("border-"))
        && !property.ends_with("-radius")
        && property != "border-collapse"
        && property != "border-spacing";
    if !is_border_line {
        return true;
    }
    let val = value.trim().trim_end_matches("!important").trim();
    matches!(val, "0" | "0px" | "none" | "transparent")
        || split_css_value_tokens(val).contains(&"var(--af-v2-border-subtle)")
        // For rules that are not Network & Cluster rules, the shared left-rule colours
        // (selected-row and tone rules) stay legal on the leading edge only, as whole tokens,
        // matching `is_allowed_v2_border_color`.
        || (allow_shared_left_rules
            && is_v2_left_rule_border_property(property)
            && split_css_value_tokens(val)
                .iter()
                .any(|token| DASHBOARD_V2_LEFT_RULE_BORDER_COLORS.contains(token)))
}

/// Whether a rule may use the shared left-rule colours on a table or tile. Not if it sits in a
/// Network & Cluster page section, and not if any selector in its list names one of those page
/// roots outside `:not(…)`, wherever the rule is written.
fn v2_rule_allows_shared_left_rules(
    selector_list: &str,
    line: usize,
    nc_ranges: &[(usize, usize)],
) -> bool {
    let in_nc_section = nc_ranges
        .iter()
        .any(|&(start, end)| (start..=end).contains(&line));
    let names_nc_root = split_top_level_commas(selector_list)
        .into_iter()
        .any(|sel| {
            let positive = css_split_not_groups(sel).1;
            [".af-network", ".af-cluster"]
                .iter()
                .any(|root| line_has_token_boundary(&positive, root))
        });
    !in_nc_section && !names_nc_root
}

#[test]
fn v2_table_tile_border_rule_allows_only_shared_left_rules() {
    assert!(is_allowed_v2_table_or_tile_border(
        "border-inline-start",
        "2px solid var(--af-v2-accent-rule)",
        true
    ));
    assert!(is_allowed_v2_table_or_tile_border(
        "border-left",
        "2px solid var(--af-v2-ok-rule)",
        true
    ));
    assert!(is_allowed_v2_table_or_tile_border(
        "border-left-color",
        "var(--af-v2-ok-rule) !important",
        true
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-top",
        "2px solid var(--af-v2-accent-rule)",
        true
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border",
        "1px solid var(--af-v2-ok-rule)",
        true
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-inline-start",
        "2px solid var(--af-v2-accent)",
        true
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-left",
        "1px solid var(--af-v2-border)",
        true
    ));
    // Whole tokens only: a mix or a longer name that contains the token is not the shared rule.
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-left",
        "2px solid color-mix(in srgb, var(--af-v2-ok-rule) 40%, red)",
        true
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-inline-start-color",
        "var(--af-v2-accent-rule-strong)",
        true
    ));
    // Inside the Network & Cluster sections the shared left rules are not allowed at all.
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-inline-start",
        "2px solid var(--af-v2-accent-rule)",
        false
    ));
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-left-color",
        "var(--af-v2-ok-rule)",
        false
    ));
    assert!(is_allowed_v2_table_or_tile_border(
        "border-left",
        "1px solid var(--af-v2-border-subtle)",
        false
    ));
    // The subtle line counts as a whole token only.
    assert!(!is_allowed_v2_table_or_tile_border(
        "border-top",
        "1px solid color-mix(in srgb, var(--af-v2-border-subtle) 40%, white)",
        false
    ));

    // The same left rule, written outside every Network & Cluster section.
    let left_rule = "{ border-left: 2px solid var(--af-v2-accent-rule); }";
    let dashboard_selected_row =
        r#"[data-ui="v2"] .af-grid table:focus-visible tr[aria-selected="true"] > td:first-child"#;
    for allowed in [
        dashboard_selected_row.to_string(),
        r#"[data-ui="v2"] .af-v2-tile:where(:not(.af-services *, .af-network *, .af-cluster *))"#
            .to_string(),
    ] {
        let caught = check_v2_table_tile_borders(&format!("{allowed} {left_rule}"), &[]);
        assert!(caught.is_empty(), "{allowed}: {caught:?}");
    }
    for rejected in [
        r#"[data-ui="v2"].af-network .af-v2-tile"#.to_string(),
        r#"[data-ui="v2"].af-cluster .af-v2-table td:first-child"#.to_string(),
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-tile"#.to_string(),
        // One Network selector withholds the allowance from the whole list.
        format!(r#"{dashboard_selected_row}, [data-ui="v2"].af-network .af-grid td"#),
    ] {
        let caught = check_v2_table_tile_borders(&format!("{rejected} {left_rule}"), &[]);
        assert!(
            caught.len() == 1 && caught[0].contains("[v2-table-tile-border]"),
            "{rejected}: {caught:?}"
        );
    }
    // Inside a section the allowance is withheld whatever the selector says.
    let caught = check_v2_table_tile_borders(
        &format!(r#"[data-ui="v2"] .af-v2-tile {left_rule}"#),
        &[(1, 1)],
    );
    assert_eq!(caught.len(), 1, "{caught:?}");
}

#[test]
fn nc_page_section_ranges_cover_the_network_and_cluster_sections() {
    let raw_css = read_input_css();
    let ranges = nc_page_section_line_ranges(&raw_css);
    assert_eq!(ranges.len(), NC_PAGE_SECTION_MARKERS.len());
    let lines: Vec<&str> = raw_css.lines().collect();
    for &(start, end) in &ranges {
        let section = lines[start - 1..end].join("\n");
        assert!(
            [
                NC_PAGE_SCOPE,
                r#"[data-ui="v2"].af-network "#,
                r#"[data-ui="v2"].af-cluster "#,
                r#"[data-ui="v2"] .af-cluster-"#,
            ]
            .iter()
            .any(|scope| section.contains(scope)),
            "NC section at input.css:{start}-{end} holds no Network & Cluster rule"
        );
    }
    // The Dashboard's shared selected-row rule, which needs the allowance, sits outside them.
    let dashboard_rule = lines
        .iter()
        .position(|line| {
            line.trim()
                == r#"[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-grid table:focus-visible tr[aria-selected="true"] > td:first-child {"#
        })
        .map(|idx| idx + 1)
        .expect("the Dashboard selected-row left rule is present");
    assert!(ranges
        .iter()
        .all(|&(start, end)| dashboard_rule < start || dashboard_rule > end));
}

fn selector_targets_v2_table_or_tile(sel: &str) -> bool {
    let subject = selector_subject(sel);
    if line_has_token_boundary(subject, ".af-v2-tile")
        || line_has_token_boundary(subject, ".af-tile")
        || line_has_token_boundary(subject, ".af-v2-table")
        || line_has_token_boundary(subject, ".af-grid")
    {
        return true;
    }
    let in_table_context =
        line_has_token_boundary(sel, ".af-v2-table") || line_has_token_boundary(sel, ".af-grid");
    if in_table_context {
        let base = subject.split([':', '[', '.']).next().unwrap_or("").trim();
        if matches!(
            base,
            "table" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td"
        ) || subject.contains(":is(th,")
            || subject.contains("td)")
        {
            return true;
        }
    }
    false
}

#[test]
fn v2_data_primitives_are_declared_and_scoped() {
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let mut violations = Vec::new();

    let required_data_primitives = [
        ".af-v2-page-head",
        ".af-v2-page-title",
        ".af-v2-lede",
        ".af-v2-sep",
        ".af-v2-inline-list",
        ".af-v2-page-actions",
        ".af-v2-strip",
        ".af-v2-tile",
        ".af-v2-tile-label",
        ".af-v2-tile-value",
        ".af-v2-tile-unit",
        ".af-v2-tile-meta",
        ".af-v2-tile-note",
        ".af-v2-tabs",
        ".af-v2-tab",
        ".af-v2-tab-count",
        ".af-v2-section",
        ".af-v2-section-head",
        ".af-v2-section-desc",
        ".af-v2-section-actions",
        ".af-v2-facts",
        ".af-v2-fact",
        ".af-v2-fact--wide",
        ".af-v2-fact-label",
        ".af-v2-fact-value",
        ".af-v2-mono",
        ".af-v2-status",
        ".af-v2-callout",
        ".af-v2-callout-title",
        ".af-v2-callout-body",
        ".af-v2-callout-facts",
        ".af-v2-callout-actions",
        ".af-v2-toolbar",
        ".af-v2-toolbar-count",
        ".af-v2-search",
        ".af-v2-seg",
        ".af-v2-table",
        ".af-v2-grid-host",
        ".af-v2-name",
        ".af-v2-modal-body",
        ".af-v2-rows",
        ".af-v2-row",
        ".af-v2-row-title",
        ".af-v2-row-desc",
        ".af-v2-switch",
        ".af-v2-field",
        ".af-v2-select",
        ".af-v2-meter",
        ".af-v2-disclosure",
        ".af-v2-empty",
    ];
    let mut found_in_layer: BTreeSet<&str> = BTreeSet::new();

    for rule in &rules {
        let in_components = rule.at_rules.iter().any(|at| at == "@layer components");
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sel.contains(".af-v2-") && !is_v2_scoped_selector(sel) {
                violations.push(format!(
                    "[v2-data-scope-leak] frontend-rs/styles/input.css:{} styles `{sel}` outside `[data-ui=\"v2\"]` (see {DESIGN_DOC_REF})",
                    rule.selector_line
                ));
            }
            if in_components && is_v2_scoped_selector(sel) {
                for &prim in &required_data_primitives {
                    if line_has_token_boundary(sel, prim) {
                        found_in_layer.insert(prim);
                    }
                }
            }
        }
    }

    for &prim in &required_data_primitives {
        if !found_in_layer.contains(prim) {
            violations.push(format!(
                "[missing-v2-data-primitive] frontend-rs/styles/input.css is missing `{prim}` under `[data-ui=\"v2\"]` inside `@layer components` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 data primitive contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn v2_skin_for_shared_primitives_is_strictly_scoped() {
    let raw_css = read_input_css();
    let start_marker = "/* === UI v2 skin for shared primitives (NC-B1) === */";
    let end_marker = "/* === end UI v2 skin for shared primitives (NC-B1) === */";

    let start = raw_css.find(start_marker).unwrap_or_else(|| {
        panic!("frontend-rs/styles/input.css is missing `{start_marker}` (see {DESIGN_DOC_REF})")
    });
    let end = raw_css[start..].find(end_marker).unwrap_or_else(|| {
        panic!("frontend-rs/styles/input.css is missing `{end_marker}` (see {DESIGN_DOC_REF})")
    }) + start;

    let skin_css = strip_css_comments(&raw_css[start..end]);
    let rules = parse_css_rules(&skin_css);
    assert!(
        !rules.is_empty(),
        "UI v2 shared-primitive skin section must declare rules (see {DESIGN_DOC_REF})"
    );

    let required_skinned_v1_classes = [
        ".af-btn",
        ".af-btn-primary",
        ".af-actions",
        ".af-input",
        ".af-tab",
        ".af-segmented",
        ".af-notice",
        ".af-grid",
        ".af-disclosure",
        ".af-code",
        ".af-caps",
        "dialog.af-modal",
        ".af-menu",
        ".af-setting-row",
        ".af-tile",
        ".af-row",
        ".af-item-title",
        ".af-empty",
    ];
    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut violations = Vec::new();

    for rule in &rules {
        if !rule_is_v2_scoped(&rule.selector) {
            violations.push(format!(
                "[v2-skin-scope-leak] UI v2 shared-primitive skin declares unscoped selector `{}` — every v2-skin rule must be prefixed with `[data-ui=\"v2\"]` (or `html[...] [data-ui=\"v2\"]`; see {DESIGN_DOC_REF})",
                rule.selector
            ));
        }
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            for &cls in &required_skinned_v1_classes {
                if sel.contains(cls) {
                    found.insert(cls);
                }
            }
        }
    }

    for &cls in &required_skinned_v1_classes {
        if !found.contains(cls) {
            violations.push(format!(
                "[missing-v2-skin] UI v2 shared-primitive skin is missing coverage for `{cls}` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 shared-primitive skin contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn v2_forbids_uppercase_text_transform() {
    let css = strip_css_comments(&read_input_css());
    let mut violations = Vec::new();

    for rule in parse_css_rules(&css) {
        if !rule_touches_v2(&rule.selector) {
            continue;
        }
        // The other uppercase v2 rules: FlowAI's conversation group label, and the initials
        // Streaming's poster shows in place of missing artwork.
        let all_exempt = split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .all(|sel| {
                line_has_token_boundary(selector_subject(sel), ".af-v2-kbd")
                    || sel == r#"[data-ui="v2"] .af-v2-convos-group-label"#
                    || sel == r#"[data-ui="v2"]:where(.af-streaming) .af-v2-poster"#
            });
        if all_exempt {
            continue;
        }
        for (line_no, property, value) in &rule.declarations {
            if property == "text-transform"
                && value
                    .trim()
                    .trim_end_matches("!important")
                    .trim()
                    .eq_ignore_ascii_case("uppercase")
            {
                violations.push(format!(
                    "[v2-no-uppercase] frontend-rs/styles/input.css:{line_no} (`{}`) sets `text-transform: {value}` — UI v2 uses sentence-case labels (only `.af-v2-kbd`, FlowAI's `.af-v2-convos-group-label` and Streaming's `.af-v2-poster` may uppercase; see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 sentence-case contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn check_v2_table_tile_borders(raw_css: &str, nc_ranges: &[(usize, usize)]) -> Vec<String> {
    let css = strip_css_comments(raw_css);
    let mut violations = Vec::new();

    for rule in parse_css_rules(&css) {
        if !rule_touches_v2(&rule.selector) {
            continue;
        }
        let targets_table_or_tile = split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(selector_targets_v2_table_or_tile);
        if !targets_table_or_tile {
            continue;
        }
        let allow_shared_left_rules =
            v2_rule_allows_shared_left_rules(&rule.selector, rule.selector_line, nc_ranges);
        for (line_no, property, value) in &rule.declarations {
            if !is_allowed_v2_table_or_tile_border(property, value, allow_shared_left_rules) {
                violations.push(format!(
                    "[v2-table-tile-border] frontend-rs/styles/input.css:{line_no} (`{}`) sets `{property}: {value}` — v2 tables and tiles must use no border or `var(--af-v2-border-subtle)` only (see {DESIGN_DOC_REF})",
                    rule.selector
                ));
            }
        }
    }
    violations
}

#[test]
fn v2_tables_and_tiles_use_only_subtle_or_no_borders() {
    let raw_css = read_input_css();
    let violations = check_v2_table_tile_borders(&raw_css, &nc_page_section_line_ranges(&raw_css));

    assert!(
        violations.is_empty(),
        "UI v2 table/tile border contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn find_nc_section_scope_violations(
    raw_css: &str,
    start_marker: &str,
    end_marker: &str,
) -> Vec<String> {
    let start = raw_css.find(start_marker).unwrap_or_else(|| {
        panic!("frontend-rs/styles/input.css is missing `{start_marker}` (see {DESIGN_DOC_REF})")
    });
    let end = raw_css[start..].find(end_marker).unwrap_or_else(|| {
        panic!("frontend-rs/styles/input.css is missing `{end_marker}` (see {DESIGN_DOC_REF})")
    }) + start;

    let section_css = strip_css_comments(&raw_css[start..end]);
    let rules = parse_css_rules(&section_css);
    assert!(
        !rules.is_empty(),
        "section `{start_marker}` must declare rules (see {DESIGN_DOC_REF})"
    );

    let line_offset = raw_css[..start].bytes().filter(|&b| b == b'\n').count();
    let mut violations = Vec::new();
    for rule in &rules {
        if !rule_is_v2_scoped(&rule.selector) {
            violations.push(format!(
                "[nc-section-scope-leak] frontend-rs/styles/input.css:{} inside `{start_marker}` declares unscoped selector `{}` — every rule in NC-B1..NC-B5 must be scoped under `[data-ui=\"v2\"]` (see {DESIGN_DOC_REF})",
                line_offset + rule.selector_line,
                rule.selector
            ));
        }
    }
    violations
}

#[test]
fn v2_nc_page_sections_are_strictly_v2_scoped() {
    let raw_css = read_input_css();
    let sections = [
        (
            "/* === UI v2 data primitives (NC-B1) === */",
            "/* === end UI v2 data primitives (NC-B1) === */",
        ),
        (
            "/* === Network v2: frame, summary, WireGuard, diagnostics (NC-B2) === */",
            "/* === end Network v2: frame, summary, WireGuard, diagnostics (NC-B2) === */",
        ),
        (
            "/* === Network v2: Tailscale, external access, Outline (NC-B3) === */",
            "/* === end Network v2: Tailscale, external access, Outline (NC-B3) === */",
        ),
        (
            "/* === Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
            "/* === end Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
        ),
        (
            "/* === Cluster v2: transcoding, grants, storage (NC-B5) === */",
            "/* === end Cluster v2: transcoding, grants, storage (NC-B5) === */",
        ),
    ];

    let mut violations = Vec::new();
    for (start_marker, end_marker) in sections {
        violations.extend(find_nc_section_scope_violations(
            &raw_css,
            start_marker,
            end_marker,
        ));
    }

    assert!(
        violations.is_empty(),
        "UI v2 NC-section scoping violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

fn normalize_selector_whitespace(sel: &str) -> String {
    sel.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_v1_uppercase_override_violations(raw_css: &str) -> Vec<String> {
    let css = strip_css_comments(raw_css);
    let rules = parse_css_rules(&css);

    let mut v1_uppercase: Vec<(usize, String)> = Vec::new();
    let mut v2_none_overrides: BTreeSet<String> = BTreeSet::new();

    for rule in &rules {
        let sets_uppercase = rule.declarations.iter().any(|(_, prop, val)| {
            prop == "text-transform"
                && val
                    .trim()
                    .trim_end_matches("!important")
                    .trim()
                    .eq_ignore_ascii_case("uppercase")
        });
        let sets_none = rule.declarations.iter().any(|(_, prop, val)| {
            prop == "text-transform"
                && val
                    .trim()
                    .trim_end_matches("!important")
                    .trim()
                    .eq_ignore_ascii_case("none")
        });

        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_selector_whitespace(sel);
            if sets_uppercase && !rule_touches_v2(&norm) {
                v1_uppercase.push((rule.selector_line, norm));
            } else if sets_none && is_v2_scoped_selector(&norm) {
                // The v1 classes concerned are rendered by Network and Cluster
                // only, so their resets carry that page scope.
                v2_none_overrides.insert(norm.replace(":where(.af-network, .af-cluster)", ""));
            }
        }
    }

    assert!(
        !v1_uppercase.is_empty(),
        "expected at least one v1 `text-transform: uppercase` selector to guard against leaking into v2"
    );

    let mut violations = Vec::new();
    for (line_no, v1_sel) in &v1_uppercase {
        let expected = format!(r#"[data-ui="v2"] {v1_sel}"#);
        if !v2_none_overrides.contains(&expected) {
            violations.push(format!(
                "[v2-missing-uppercase-reset] frontend-rs/styles/input.css:{line_no} sets `text-transform: uppercase` on v1 selector `{v1_sel}` without a matching `{expected} {{ text-transform: none; }}` override (see {DESIGN_DOC_REF})"
            ));
        }
    }
    violations
}

#[test]
fn v2_overrides_every_v1_uppercase_selector() {
    let violations = find_v1_uppercase_override_violations(&read_input_css());
    assert!(
        violations.is_empty(),
        "UI v2 uppercase-reset contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn v2_nc_section_and_uppercase_guards_fail_when_broken() {
    // Negative test 1: an unscoped selector added inside NC-B4 must trip the section guard.
    let leaked_section = r#"
/* === Cluster v2: frame, summary, peers, pairing (NC-B4) === */
@layer components {
  [data-ui="v2"] .af-cluster-ok { color: inherit; }
  .af-cluster-leaked { color: red; }
}
/* === end Cluster v2: frame, summary, peers, pairing (NC-B4) === */
"#;
    let scope_violations = find_nc_section_scope_violations(
        leaked_section,
        "/* === Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
        "/* === end Cluster v2: frame, summary, peers, pairing (NC-B4) === */",
    );
    assert_eq!(scope_violations.len(), 1, "{scope_violations:?}");
    assert!(
        scope_violations[0].contains(".af-cluster-leaked"),
        "{scope_violations:?}"
    );

    // Negative test 2: a v1 uppercase selector without a matching `[data-ui="v2"]` reset must fail.
    let missing_reset = r#"
.af-caps { text-transform: uppercase; }
.af-page-eyebrow { text-transform: uppercase; }
[data-ui="v2"] .af-caps { text-transform: none; }
"#;
    let uppercase_violations = find_v1_uppercase_override_violations(missing_reset);
    assert_eq!(uppercase_violations.len(), 1, "{uppercase_violations:?}");
    assert!(
        uppercase_violations[0].contains(".af-page-eyebrow"),
        "{uppercase_violations:?}"
    );
}

#[test]
fn light_theme_buttons_are_soft_filled_and_menu_items_stay_transparent_at_rest() {
    let raw_css = read_input_css();
    let skin_css = strip_css_comments(nc_section(
        &raw_css,
        "UI v2 skin for shared primitives (NC-B1)",
    ));
    let primitives_css = strip_css_comments(nc_section(&raw_css, "UI v2 data primitives (NC-B1)"));
    let rules = parse_css_rules(&skin_css);

    // Secondary buttons look the same on the page and in a panel: the base soft
    // fill, with no light-theme outline or white-card variant.
    for rule in rules.iter().chain(parse_css_rules(&primitives_css).iter()) {
        for sel in split_top_level_commas(&rule.selector) {
            let sel = normalize_selector_whitespace(sel);
            let subject = selector_subject(&sel);
            if !sel.contains(r#"html[data-theme="light"]"#)
                || !(line_has_token_boundary(subject, ".af-btn")
                    || line_has_token_boundary(subject, ".af-v2-btn"))
                || sel.contains(".af-menu >")
            {
                continue;
            }
            for (line_no, property, value) in &rule.declarations {
                let outlines = property.starts_with("border")
                    && property != "border-radius"
                    && value.trim() != "0";
                let white =
                    property.starts_with("background") && value.contains("var(--af-v2-surface-1)");
                assert!(
                    !outlines && !white,
                    "input.css:{line_no} (`{sel}`) sets `{property}: {value}` — light secondary buttons are soft-filled with no outline"
                );
            }
        }
    }

    let mut found_light_menu_rest_transparent = false;
    let mut found_light_menu_focus_surface2 = false;
    let mut found_light_menu_hover_surface2 = false;

    for rule in &rules {
        let sel = normalize_selector_whitespace(&rule.selector);
        if sel.contains(r#"html[data-theme="light"]"#) && sel.contains(".af-menu >") {
            let sets_transparent = rule
                .declarations
                .iter()
                .any(|(_, prop, val)| prop == "background-color" && val.trim() == "transparent");
            let sets_surface2 = rule.declarations.iter().any(|(_, prop, val)| {
                prop == "background-color" && val.contains("var(--af-v2-surface-2)")
            });
            if sets_transparent && !sel.contains(":hover") && !sel.contains(":focus-visible") {
                found_light_menu_rest_transparent = true;
            }
            if sets_surface2 && sel.contains(":focus-visible") && sel.contains(":active") {
                found_light_menu_focus_surface2 = true;
            }
            if sets_surface2 && sel.contains(":hover") {
                found_light_menu_hover_surface2 = true;
            }
        }
    }

    assert!(
        found_light_menu_rest_transparent,
        "missing explicit light-theme `.af-menu > … {{ background-color: transparent }}` rest rule (WO 1.1)"
    );
    assert!(
        found_light_menu_focus_surface2,
        "missing explicit light-theme `.af-menu > …` `:focus-visible`/`:active` surface-2 rule (WO 1.1)"
    );
    assert!(
        found_light_menu_hover_surface2,
        "missing explicit light-theme `.af-menu > …` `:hover` surface-2 rule (WO 1.1)"
    );
}

/// A resting border on a control in a sunken dialog panel out-ranks the shared
/// `:focus` rules and hides keyboard focus in light.
#[test]
fn sunken_dialog_control_rules_never_hide_the_focus_border() {
    let css = strip_css_comments(&read_input_css());
    let controls = [
        ".af-input",
        ".af-select",
        ".af-v2-input",
        ".af-v2-input-wrap",
        ".af-v2-select",
    ];
    let mut found_light_rest_rule = false;
    let mut violations = Vec::new();

    for rule in parse_css_rules(&css) {
        for sel in split_top_level_commas(&rule.selector) {
            let sel = normalize_selector_whitespace(sel);
            if !sel.contains("dialog.af-modal .af-v2-panel")
                || !controls
                    .iter()
                    .any(|class| line_has_token_boundary(&sel, class))
            {
                continue;
            }
            let stops_at_focus = sel.contains(":not(:focus-within)");
            for (line_no, property, value) in &rule.declarations {
                if !property.starts_with("border") || property == "border-radius" {
                    continue;
                }
                let is_focus_rule = !stops_at_focus && sel.contains(":focus");
                if is_focus_rule && value.contains("var(--af-v2-accent)") {
                    continue;
                }
                if stops_at_focus && value.trim() == "transparent" {
                    found_light_rest_rule |= sel.starts_with(r#"html[data-theme="light"]"#);
                    continue;
                }
                violations.push(format!(
                    "[v2-dialog-focus] frontend-rs/styles/input.css:{line_no} (`{sel}`) sets `{property}: {value}` on a control in a sunken dialog panel — keep it borderless (`transparent`) and scope it with `:not(:focus-within)`"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "sunken dialog control contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
    assert!(
        found_light_rest_rule,
        "missing the light-theme borderless rule for controls in sunken dialog panels"
    );
}

#[test]
fn v2_grid_columns_share_their_edges_with_headers_and_toolbar() {
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let declares = |selector: &str, property: &str, value: &str| {
        rules.iter().any(|rule| {
            normalize_selector_whitespace(&rule.selector) == selector
                && rule
                    .declarations
                    .iter()
                    .any(|(_, prop, val)| prop == property && val == value)
        })
    };

    // Numeric header: nothing is reserved after the label, so it ends where the
    // right-aligned values end.
    let numeric_button = r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-grid-host .af-v2-grid-th.af-v2-num .af-v2-grid-sort-btn"#;
    assert!(declares(numeric_button, "flex-direction", "row-reverse"));
    assert!(declares(numeric_button, "padding-inline", "0"));
    // First column: 16px, like the toolbar and the footer hint.
    assert!(declares(
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-panel :is(.af-v2-table, .af-v2-grid-table) tr > :is(th, td):first-child:not([colspan])"#,
        "padding-inline-start",
        "16px"
    ));
    // Last column: the same 16px on the end side, except a row-actions column.
    assert!(declares(
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-panel :is(.af-v2-table, .af-v2-grid-table) tr > :is(th, td):last-child:not([colspan]):not(.af-net-col-actions)"#,
        "padding-inline-end",
        "16px"
    ));
    // Stacked rows carry the inset themselves, so their edge cells add none.
    assert!(declares(
        r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-v2-panel .af-v2-table.af-net-wg-table tbody tr > :is(th, td):is(:first-child, :last-child):not([colspan])"#,
        "padding-inline",
        "0"
    ));
}

const NC_PAGE_SCOPE: &str = r#"[data-ui="v2"]:where(.af-network, .af-cluster)"#;

fn nc_section<'a>(raw_css: &'a str, name: &str) -> &'a str {
    let start_marker = format!("/* === {name} === */");
    let end_marker = format!("/* === end {name} === */");
    let start = raw_css
        .find(&start_marker)
        .unwrap_or_else(|| panic!("input.css is missing `{start_marker}`"));
    let end = raw_css[start..]
        .find(&end_marker)
        .unwrap_or_else(|| panic!("input.css is missing `{end_marker}`"))
        + start;
    &raw_css[start..end]
}

/// The shared Network & Cluster sections use class names that FlowAI and the
/// foundation also style, so each of their rules names the two page roots.
fn nc_page_scope_violations(css: &str) -> Vec<String> {
    let page_lists = [
        r#"[data-ui="v2"]:where(:not(.af-streaming)).af-page:is(.af-network, .af-cluster, [data-layout="data"])"#,
        r#"[data-ui="v2"]:where(:not(.af-streaming)):is(.af-network, .af-cluster, [data-layout="data"])"#,
    ];
    let mut violations = Vec::new();
    for rule in parse_css_rules(css) {
        for sel in split_top_level_commas(&rule.selector) {
            let sel = normalize_selector_whitespace(sel);
            if sel.is_empty() {
                continue;
            }
            let Some(attr) = sel.find(r#"[data-ui="v2"]"#) else {
                violations.push(format!("line {}: `{sel}`", rule.selector_line));
                continue;
            };
            let from_attr = &sel[attr..];
            if !from_attr.starts_with(NC_PAGE_SCOPE)
                && !page_lists.iter().any(|list| from_attr.starts_with(list))
            {
                violations.push(format!("line {}: `{sel}`", rule.selector_line));
            }
        }
    }
    violations
}

#[test]
fn v2_nc_shared_sections_are_scoped_to_the_network_and_cluster_roots() {
    let raw_css = read_input_css();
    for name in [
        "UI v2 data primitives (NC-B1)",
        "UI v2 skin for shared primitives (NC-B1)",
    ] {
        let violations = nc_page_scope_violations(&strip_css_comments(nc_section(&raw_css, name)));
        assert!(
            violations.is_empty(),
            "`{name}` rules must start `{NC_PAGE_SCOPE}` so they cannot restyle other v2 pages:\n{}",
            violations.join("\n")
        );
    }

    let leak = r#"[data-ui="v2"] .af-v2-facts { display: grid; }"#;
    assert_eq!(nc_page_scope_violations(leak).len(), 1);
}

/// Ghost buttons are soft-filled app-wide.
#[test]
fn v2_nc_sections_never_make_a_ghost_button_transparent() {
    let raw_css = read_input_css();
    for name in [
        "UI v2 data primitives (NC-B1)",
        "UI v2 skin for shared primitives (NC-B1)",
        "Network v2: frame, summary, WireGuard, diagnostics (NC-B2)",
        "Cluster v2: transcoding, grants, storage (NC-B5)",
        "Cluster v2: frame, summary, peers, pairing (NC-B4)",
        "Network v2: Tailscale, external access, Outline (NC-B3)",
    ] {
        for rule in parse_css_rules(&strip_css_comments(nc_section(&raw_css, name))) {
            if !rule.selector.contains("ghost") {
                continue;
            }
            for (_, property, value) in &rule.declarations {
                assert!(
                    !(property.starts_with("background") && value.contains("transparent")),
                    "`{name}`: `{}` sets `{property}: {value}` on a ghost button",
                    rule.selector
                );
            }
        }
    }
}

#[test]
fn nc_tone_line_exemptions_all_match_a_declaration() {
    let rules = parse_css_rules(&strip_css_comments(&read_input_css()));
    for (selector, property, value) in NC_TONE_LINE_EXEMPTIONS {
        assert!(
            rules.iter().any(|rule| rule.selector == *selector
                && rule
                    .declarations
                    .iter()
                    .any(|(_, prop, val)| prop == property && val == value)),
            "unused exemption: `{selector}` {{ {property}: {value} }}"
        );
    }
}

/// FlowAI styles `.af-v2-facts` / `.af-v2-fact` for its approval callout without
/// a page scope; the data-page facts reset what those rules set.
#[test]
fn v2_nc_facts_reset_the_flowai_approval_fact_styles() {
    let raw_css = read_input_css();
    let css = strip_css_comments(nc_section(&raw_css, "UI v2 data primitives (NC-B1)"));
    let rules = parse_css_rules(&css);
    let declares = |subject: &str, property: &str, value: &str| {
        let wanted = format!("{NC_PAGE_SCOPE} {subject}");
        rules.iter().any(|rule| {
            split_top_level_commas(&rule.selector)
                .into_iter()
                .any(|sel| normalize_selector_whitespace(sel) == wanted)
                && rule
                    .declarations
                    .iter()
                    .any(|(_, prop, val)| prop == property && val == value)
        })
    };
    for (subject, property, value) in [
        (".af-v2-facts", "margin", "0"),
        (".af-v2-fact", "border-left", "0"),
        (".af-v2-fact:first-child", "padding-left", "18px"),
        (".af-v2-fact:nth-child(odd)", "padding-left", "18px"),
        (".af-v2-fact:nth-child(n + 3)", "border-top", "0"),
        (".af-v2-fact:nth-child(n + 3)", "padding-top", "12px"),
        ("dt.af-v2-fact-label", "font-size", "12px"),
        ("dd.af-v2-fact-value", "font-size", "13.5px"),
        ("dd.af-v2-fact-value", "font-weight", "400"),
    ] {
        assert!(
            declares(subject, property, value),
            "missing `{subject} {{ {property}: {value} }}`"
        );
    }
}

// --- Other pages' shared skins never reach Network or Cluster ---

const NC_PAGE_ROOT_EXCLUSIONS: [&str; 2] = [".af-network *", ".af-cluster *"];
const NC_DASHBOARD_SHARED_MARKERS: (&str, &str) = (
    "/* === UI v2 shared additions (Dashboard B1) === */",
    "/* === end UI v2 shared additions (Dashboard B1) === */",
);
/// The Dashboard shared-section selectors that carry a page exclusion, by identity: each is listed
/// without its `:where(:not(…))`, sorted, once per occurrence in `input.css`. Dropping a guard,
/// moving one or adding a rule changes this list or the next one.
const NC_DASHBOARD_EXCLUDED_SELECTORS: &[&str] = &[
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn-primary"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn-primary:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn-primary:not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"]):disabled"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"]):not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="danger"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-drawer dialog.af-modal"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-empty"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-empty h3"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-empty p"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-input"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-input::placeholder"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-input:focus"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-input:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-modal-head .af-btn:not([role="switch"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-modal-head .af-btn:not([role="switch"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-modal-head .af-btn:not([role="switch"]):not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-section"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-tag"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-tag-accent"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-btn[data-tone="accent"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-btn[data-tone="accent"]:not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-title"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-title > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="accent"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="bad"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="bad"] :is(.af-v2-callout-main, .af-v2-callout-title) > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="warn"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="warn"] :is(.af-v2-callout-main, .af-v2-callout-title) > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="warn"] > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-code"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts dd"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts dt"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts--inline"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts--inline dd"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts--inline dt"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-facts--wide"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-field"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-field > label"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meta"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-row"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-row + .af-v2-row"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-rows"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-section-head"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-section-head .af-v2-tools"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-section-head > :is(h2, h3)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg button"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg button:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg button:is([aria-pressed="true"], [aria-selected="true"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg button:not([aria-pressed="true"]):not([aria-selected="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg::-webkit-scrollbar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select--inline"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select--inline > select"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select--inline > select:focus"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select--inline:focus-within"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-toolbar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-tools"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) :is(select.af-v2-input, .af-v2-select, .af-v2-select--inline > select, .af-input) option"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) :is(select.af-v2-input, .af-v2-select, .af-v2-select--inline > select, select.af-input)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) :is(select.af-v2-input, .af-v2-select, .af-v2-select--inline):not(:disabled):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) dialog.af-modal"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) dialog.af-modal .af-modal-head"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress::-moz-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress::-webkit-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress::-webkit-progress-value"#,
    r#"html:not([data-touch-mode="false"]) [data-ui="v2"]:where(:not(.af-streaming)) :is( .af-v2-seg button, .af-segmented > .af-tab, .af-modal-head .af-btn:not([role="switch"]) )"#,
    r#"html:not([data-touch-mode="false"]) [data-ui="v2"]:where(:not(.af-streaming)) :is( .af-v2-seg button, .af-v2-disclosure > summary, .af-v2-select, select.af-v2-input, .af-v2-select--inline, .af-v2-select--inline > select, .af-btn, .af-btn-primary, .af-segmented > .af-tab )"#,
    r#"html:not([data-touch-mode="false"]) [data-ui="v2"]:where(:not(.af-streaming)) :is(.af-input, .af-v2-select--inline > select)"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-v2-code"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-v2-seg button:is([aria-pressed="true"], [aria-selected="true"])"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) :is(select.af-v2-input, .af-v2-select, .af-v2-select--inline > select, select.af-input)"#,
    r#"html[data-touch-mode="true"] [data-ui="v2"]:where(:not(.af-streaming)) :is( .af-v2-seg button, .af-segmented > .af-tab, .af-modal-head .af-btn:not([role="switch"]) )"#,
    r#"html[data-touch-mode="true"] [data-ui="v2"]:where(:not(.af-streaming)) :is( .af-v2-seg button, .af-v2-disclosure > summary, .af-v2-select, select.af-v2-input, .af-v2-select--inline, .af-v2-select--inline > select, .af-btn, .af-btn-primary, .af-segmented > .af-tab, .af-input )"#,
];
/// The rest of the Dashboard shared section: selectors with no page exclusion, listed the same way.
/// A new one is a decision to make: give it the page exclusion, or add it here after checking what
/// it does on Network and Cluster.
const NC_DASHBOARD_UNEXCLUDED_SELECTORS: &[&str] = &[
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn-primary:disabled"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn-primary[aria-disabled="true"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[aria-disabled="true"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[aria-pressed="true"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="accent"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="accent"]:not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="warn"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[data-tone="warn"]:not(:disabled):not([aria-disabled="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-chart path.af-wasm-area-curve"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-chart path.af-wasm-secondary-curve"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-chart svg text"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-chart-tooltip"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-disclosure"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-disclosure:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid + p"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid :is(th, tbody tr:not([data-grid-spacer]) > td):is(:first-child, :last-child)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid table:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid table:focus-visible tr[aria-selected="true"] > td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid table:focus-visible tr[aria-selected="true"] > td:first-child"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid tbody tr:not([data-grid-spacer]) > td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid tbody tr:not([data-grid-spacer]):hover > td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid th"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-grid thead"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-notice"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-notice-danger"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-notice-info"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-notice-ok"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-notice-warn"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-ov-row:has(> .af-v2-panel:first-child .af-empty):has(> .af-v2-panel:last-child .af-empty)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-section-head"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-section-head > :is(h2, h3)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-section-title"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-section-title"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented > .af-tab"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented > .af-tab:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented > .af-tab:is(.af-tab-active, [aria-pressed="true"], [aria-selected="true"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented > .af-tab:not(.af-tab-active):not([aria-pressed="true"]):not([aria-selected="true"]):hover"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-segmented::-webkit-scrollbar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-skeleton"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-body"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-body--mono"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-content"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-main"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout-main > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="bad"] > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="ok"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="ok"] :is(.af-v2-callout-main, .af-v2-callout-title) > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-callout[data-tone="ok"] > .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary .af-v2-disclosure-chev"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary > .af-icon:first-child"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary::-webkit-details-marker"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary::marker"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure > summary:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure[open] > summary .af-v2-disclosure-chev"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-disclosure[open] > summary > .af-icon:first-child"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-hint"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-legend"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-legend :is(b, strong)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-legend > span"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-buffer"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="bad"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="danger"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="muted"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="ok"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="series-2"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="two"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter-fill[data-tone="warn"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="bad"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="danger"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="muted"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="ok"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="series-2"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="two"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-meter[data-tone="warn"] .af-v2-meter-fill"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel .af-empty"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel .af-grid-empty"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel--pad"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel--pad"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel-head"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel-head .af-v2-tools"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel-head :is(h2, h3)"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-panel-lede"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select--inline > label"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-select:focus-visible"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack--lg"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack--thin"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="bad"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="muted"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="ok"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="series-2"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="two"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stack-seg[data-tone="warn"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-label"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-label .af-icon"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-sub"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-unit"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stat-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stats"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-stats"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch--two"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="bad"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="muted"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="ok"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="series-2"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="two"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-swatch[data-tone="warn"]"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table tbody tr:hover td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table tbody tr:last-child td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table td"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table th"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-table-num"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-tile"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-toolbar .af-v2-input-wrap"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-v2-toolbar .af-v2-input-wrap"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="bad"]::-moz-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="bad"]::-webkit-progress-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="muted"]::-moz-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="muted"]::-webkit-progress-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="ok"]::-moz-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="ok"]::-webkit-progress-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="warn"]::-moz-progress-bar"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) progress[data-tone="warn"]::-webkit-progress-value"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) select.af-input"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) select.af-v2-input"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)) select.af-v2-input:focus-visible"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-btn:not([role="switch"])[aria-pressed="true"]"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-empty h3:is(.text-slate-100, .text-slate-200, .text-slate-300, .text-white):not(.af-btn-primary):not([data-tone="primary"]):not(.af-skip-link)"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-segmented > .af-tab:is(.af-tab-active, [aria-pressed="true"], [aria-selected="true"])"#,
    r#"html[data-theme="light"] [data-ui="v2"]:where(:not(.af-streaming)) .af-v2-tile"#,
];
/// A shared selector written for another page's root may use `[data-ui="v2"]` as its subject.
const NC_OTHER_PAGE_ROOTS: [&str; 4] = [
    ".af-flowai",
    ".af-overview",
    ".af-services",
    ".af-marketplace",
];
/// The one selector that cannot be excluded: it matches the page roots themselves, which a
/// descendant exclusion cannot reach. It is allowed only while it declares nothing but the Dashboard's
/// chart tokens, which neither page reads.
const NC_INERT_DASHBOARD_SELECTOR: &str = STREAMING_EXCLUSION;
const NC_INERT_PROPERTY_PREFIX: &str = "--af-chart-";

/// Index of the `)` that closes a group whose `(` has just been consumed.
fn css_group_end(rest: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(idx),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// A selector without its `:where(:not(… *))` page exclusions: the identity the inventories list.
/// An exclusion of a page root itself, such as `STREAMING_EXCLUSION`, is part of the identity.
fn selector_without_page_exclusions(sel: &str) -> String {
    let sel = normalize_selector_whitespace(sel);
    let mut out = String::new();
    let mut rest = sel.as_str();
    while let Some(at) = rest.find(":where(:not(") {
        let body = &rest[at + ":where(".len()..];
        let Some(close) = css_group_end(body) else {
            break;
        };
        let excludes_descendants = body[..close].contains(" *");
        let keep = if excludes_descendants {
            at
        } else {
            at + ":where(".len() + close + 1
        };
        out.push_str(&rest[..keep]);
        rest = &body[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Whether the selector's subject is a v2 page root itself, which no descendant exclusion can keep
/// it off.
fn selector_matches_a_page_root(sel: &str) -> bool {
    let subject = css_split_not_groups(selector_subject(sel)).1;
    subject.contains("[data-ui=")
        && !NC_OTHER_PAGE_ROOTS
            .iter()
            .any(|page| line_has_token_boundary(&subject, page))
}

/// `- ` lines for pinned selectors that are gone, `+ ` lines for selectors that are new.
fn nc_inventory_diff(pinned: &[&str], found: &[String]) -> String {
    let mut unmatched: Vec<&str> = found.iter().map(String::as_str).collect();
    let mut lines = Vec::new();
    for wanted in pinned {
        match unmatched.iter().position(|sel| sel == wanted) {
            Some(at) => {
                unmatched.remove(at);
            }
            None => lines.push(format!("  - {wanted}")),
        }
    }
    unmatched.sort_unstable();
    lines.extend(unmatched.iter().map(|sel| format!("  + {sel}")));
    lines.join("\n")
}

/// Whether the subject compound carries one `:where(:not(…))` that lists both page exclusions
/// before any pseudo-element. The `:where(` must hold that `:not(…)` and nothing else.
fn selector_excludes_network_and_cluster(sel: &str) -> bool {
    let subject = selector_subject(sel);
    let end = subject.find("::").unwrap_or(subject.len());
    let head = &subject[..end];
    head.match_indices(":where(:not(").any(|(at, open)| {
        let rest = &head[at + open.len()..];
        let Some(close) = css_group_end(rest) else {
            return false;
        };
        // `:where(:not(…), *)` would exclude nothing.
        if !rest[close + 1..].starts_with(')') {
            return false;
        }
        let listed: Vec<&str> = split_top_level_commas(&rest[..close])
            .into_iter()
            .map(str::trim)
            .collect();
        NC_PAGE_ROOT_EXCLUSIONS
            .iter()
            .all(|root| listed.contains(root))
    })
}

/// The Dashboard's excluded selectors and every selector of the Svc/Mkt shared section must keep
/// off `.af-network` and `.af-cluster`.
fn check_other_pages_shared_skins_exclude_nc(
    raw_css: &str,
    pinned_excluded: &[&str],
    pinned_unexcluded: &[&str],
) -> Vec<String> {
    let mut violations = Vec::new();
    let svcmkt = SVCMKT_V2_SECTION_MARKERS[0];
    let sections = [
        (NC_DASHBOARD_SHARED_MARKERS, true),
        ((svcmkt.1, svcmkt.2), false),
    ];
    let stripped = strip_css_comments(raw_css);
    let rules = parse_css_rules(&stripped);

    for ((start_marker, end_marker), is_dashboard) in sections {
        let (Some(start), Some(end)) = (
            css_marker_line(raw_css, start_marker),
            css_marker_line(raw_css, end_marker),
        ) else {
            violations.push(format!(
                "[v2-nc-exclusion-section-missing] missing marker pair `{start_marker}` .. `{end_marker}`"
            ));
            continue;
        };
        let mut checked = 0usize;
        let mut excluded_found = Vec::new();
        let mut unexcluded_found = Vec::new();
        for rule in &rules {
            if rule.selector_line < start
                || rule.selector_line > end
                || rule.at_rules.iter().any(|at| at.contains("keyframes"))
            {
                continue;
            }
            let line = rule.selector_line;
            for sel in split_top_level_commas(&rule.selector)
                .into_iter()
                .map(str::trim)
                // A rule on `:root` itself declares tokens; `:root … .x` is checked like any other.
                .filter(|s| !s.is_empty() && !selector_subject(s).starts_with(":root"))
            {
                // Settings', Files' and the admin pages' root exclusions are their own guards' to
                // check (`settings_v2_css_is_scoped_and_other_pages_exclude_it`,
                // `files_v2_css_is_scoped_and_other_pages_exclude_it`,
                // `admin_v2_exclusions_keep_shared_skins_off_users_quotas_and_audit`); they do not
                // change which selector this is.
                let identity = sel
                    .replace(SETTINGS_V2_ROOT_GUARD, "")
                    .replace(FILES_V2_ROOT_GUARD, "")
                    .replace(ADMIN_V2_ROOT_GUARD, "");
                if is_dashboard && identity == NC_INERT_DASHBOARD_SELECTOR {
                    if rule
                        .declarations
                        .iter()
                        .any(|(_, prop, _)| !prop.starts_with(NC_INERT_PROPERTY_PREFIX))
                    {
                        violations.push(format!(
                            "[v2-nc-exclusion-inert-rule] frontend-rs/styles/input.css:{line} `{sel}` matches the Network and Cluster roots and may declare only `{NC_INERT_PROPERTY_PREFIX}*` tokens"
                        ));
                    }
                    continue;
                }
                // Selectors written for the roots themselves: a descendant exclusion cannot help.
                if selector_matches_a_page_root(sel) {
                    violations.push(format!(
                        "[v2-nc-exclusion-root-selector] frontend-rs/styles/input.css:{line} `{sel}` matches the page roots; only the Dashboard section's `{NC_INERT_DASHBOARD_SELECTOR}` token rule is allowed to"
                    ));
                }
                if is_dashboard {
                    // The excluded set: selectors that carry a `:where(:not(…))` naming a page root.
                    let carries_page_exclusion = sel.contains(":where(:not(")
                        && [
                            "af-services",
                            "af-marketplace",
                            "af-svc-",
                            "af-network",
                            "af-cluster",
                        ]
                        .iter()
                        .any(|page| sel.contains(page));
                    if !carries_page_exclusion {
                        unexcluded_found.push(normalize_selector_whitespace(&identity));
                        continue;
                    }
                    excluded_found.push(selector_without_page_exclusions(&identity));
                }
                checked += 1;
                if !selector_excludes_network_and_cluster(sel) {
                    violations.push(format!(
                        "[v2-nc-exclusion-missing] frontend-rs/styles/input.css:{line} `{sel}` can match inside `.af-network` or `.af-cluster`: exclude both in a `:where(:not(…))` on its subject compound, before any pseudo-element"
                    ));
                }
            }
        }
        if is_dashboard {
            for (name, pinned, found) in [
                (
                    "NC_DASHBOARD_EXCLUDED_SELECTORS",
                    pinned_excluded,
                    &excluded_found,
                ),
                (
                    "NC_DASHBOARD_UNEXCLUDED_SELECTORS",
                    pinned_unexcluded,
                    &unexcluded_found,
                ),
            ] {
                let diff = nc_inventory_diff(pinned, found);
                if !diff.is_empty() {
                    violations.push(format!(
                        "[v2-nc-exclusion-inventory] the Dashboard shared section differs from {name} (- gone, + new):\n{diff}"
                    ));
                }
            }
        }
        if !is_dashboard && checked == 0 {
            violations.push(
                "[v2-nc-exclusion-section-empty] no Svc/Mkt shared selectors found".to_string(),
            );
        }
    }
    violations
}

#[test]
fn v2_other_pages_shared_skin_exclusions_cover_network_and_cluster() {
    for pinned in [
        NC_DASHBOARD_EXCLUDED_SELECTORS,
        NC_DASHBOARD_UNEXCLUDED_SELECTORS,
    ] {
        assert!(pinned.is_sorted(), "keep the pinned selectors sorted");
    }
    let violations = check_other_pages_shared_skins_exclude_nc(
        &read_input_css(),
        NC_DASHBOARD_EXCLUDED_SELECTORS,
        NC_DASHBOARD_UNEXCLUDED_SELECTORS,
    );
    assert!(
        violations.is_empty(),
        "shared skins that can reach Network or Cluster ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn v2_other_pages_shared_skin_check_rejects_missing_and_misplaced_exclusions() {
    let wrap = |dashboard: &str, svcmkt: &str| {
        format!(
            "/* === UI v2 shared additions (Dashboard B1) === */\n@layer components {{\n{dashboard}\n}}\n/* === end UI v2 shared additions (Dashboard B1) === */\n/* === UI v2 shared additions (Svc/Mkt B1) === */\n@layer components {{\n{svcmkt}\n}}\n/* === end UI v2 shared additions (Svc/Mkt B1) === */\n"
        )
    };
    let dashboard = r#"  [data-ui="v2"]:where(:not(.af-streaming)) { --af-chart-grid: var(--af-v2-chart-grid); }
  [data-ui="v2"] .af-btn:where(:not(.af-services *, .af-network *, .af-cluster *)) { gap: 7px; }
  [data-ui="v2"] progress:where(:not(.af-services *, .af-network *, .af-cluster *))::-webkit-progress-bar { height: 4px; }
  [data-ui="v2"] .af-ov-only { gap: 7px; }
  :root[data-theme="light"] { --af-v2-ov: 0; }"#;
    let excluded = [
        r#"[data-ui="v2"] .af-btn"#,
        r#"[data-ui="v2"] progress::-webkit-progress-bar"#,
    ];
    let unexcluded = [r#"[data-ui="v2"] .af-ov-only"#];
    let svcmkt = r#"  [data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-network *, .af-cluster *)) { min-width: 224px; }"#;
    let check = |dashboard: &str, svcmkt: &str| {
        check_other_pages_shared_skins_exclude_nc(&wrap(dashboard, svcmkt), &excluded, &unexcluded)
    };
    let ok = check(dashboard, svcmkt);
    assert!(ok.is_empty(), "guarded fixture must pass: {ok:?}");

    // A new rule carrying a page exclusion, or none, also changes an inventory, so each case
    // lists the tags it must raise.
    let missing = "[v2-nc-exclusion-missing]";
    let root = "[v2-nc-exclusion-root-selector]";
    let inventory = "[v2-nc-exclusion-inventory]";
    let dashboard_cases: [(&str, &[&str]); 11] = [
        // A missing root, either one.
        (
            r#"  [data-ui="v2"] .af-tag:where(:not(.af-services *, .af-network *)) { gap: 7px; }"#,
            &[missing, inventory],
        ),
        (
            r#"  [data-ui="v2"] .af-tag:where(:not(.af-services *, .af-cluster *)) { gap: 7px; }"#,
            &[missing, inventory],
        ),
        // The two roots split over two exclusions of which one is on an ancestor.
        (
            r#"  [data-ui="v2"]:where(:not(.af-network *, .af-cluster *)) .af-tag:where(:not(.af-services *)) { gap: 7px; }"#,
            &[missing, inventory],
        ),
        // After a pseudo-element.
        (
            r#"  [data-ui="v2"] progress::-webkit-progress-value:where(:not(.af-services *, .af-network *, .af-cluster *)) { height: 4px; }"#,
            &[missing, inventory],
        ),
        // A `:where` that holds more than the `:not(…)` excludes nothing.
        (
            r#"  [data-ui="v2"] .af-tag:where(:not(.af-services *, .af-network *, .af-cluster *), *) { gap: 7px; }"#,
            &[missing, inventory],
        ),
        // Any other rule on the roots themselves.
        (
            r#"  html[data-theme="light"] [data-ui="v2"] { color: red; }"#,
            &[root, inventory],
        ),
        (
            r#"  [data-ui="v2"].af-page { color: red; }"#,
            &[root, inventory],
        ),
        (
            r#"  [data-ui="v2"]:where(:not(.af-streaming)) { color: red; }"#,
            &["[v2-nc-exclusion-inert-rule]"],
        ),
        // The same without the Streaming exclusion is not the token rule.
        (r#"  [data-ui="v2"] { color: red; }"#, &[root, inventory]),
        // A new rule without an exclusion, including one led by `:root`.
        (
            r#"  [data-ui="v2"] .af-btn-primary { gap: 7px; }"#,
            &[inventory],
        ),
        (
            r#"  :root[data-theme="light"] [data-ui="v2"] .af-tag { gap: 7px; }"#,
            &[inventory],
        ),
    ];
    for (body, tags) in dashboard_cases {
        let caught = check(&format!("{dashboard}\n{body}"), svcmkt);
        for tag in tags {
            assert!(
                caught.iter().any(|v| v.contains(tag)),
                "{tag} expected for `{body}`: {caught:?}"
            );
        }
        assert!(
            caught
                .iter()
                .all(|v| tags.iter().any(|tag| v.contains(tag))),
            "only {tags:?} expected for `{body}`: {caught:?}"
        );
    }

    // A dropped guard, and a guard moved to another selector: the diff names both sides.
    let guard = ":where(:not(.af-services *, .af-network *, .af-cluster *))";
    let guarded = format!(".af-btn{guard}");
    let dropped = dashboard.replace(&guarded, ".af-btn");
    let moved = dropped.replace(".af-ov-only", &format!(".af-ov-only{guard}"));
    for (css, gone, new) in [
        (
            dropped,
            r#"  - [data-ui="v2"] .af-btn"#,
            r#"  + [data-ui="v2"] .af-btn"#,
        ),
        (
            moved,
            r#"  - [data-ui="v2"] .af-btn"#,
            r#"  + [data-ui="v2"] .af-ov-only"#,
        ),
    ] {
        let caught = check(&css, svcmkt);
        assert!(
            !caught.is_empty() && caught.iter().all(|v| v.contains(inventory)),
            "{caught:?}"
        );
        let report = caught.join("\n");
        assert!(report.contains(gone) && report.contains(new), "{report}");
    }

    for (body, tag) in [
        (
            r#"  [data-ui="v2"] .af-menu { min-width: 224px; }"#,
            missing,
        ),
        (
            r#"  [data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-overview *)) { min-width: 224px; }"#,
            missing,
        ),
        (
            r#"  [data-ui="v2"] .af-menu:not(.af-network *, .af-cluster *) { min-width: 224px; }"#,
            missing,
        ),
        (
            r#"  [data-ui="v2"] .af-menu::before:where(:not(.af-network *, .af-cluster *)) { content: ""; }"#,
            missing,
        ),
        (
            r#"  [data-ui="v2"] .af-menu:where(:not(.af-network *, .af-cluster *), *) { min-width: 224px; }"#,
            missing,
        ),
        (
            r#"  :root[data-theme="light"] [data-ui="v2"] .af-menu { min-width: 224px; }"#,
            missing,
        ),
        (
            r#"  [data-ui="v2"].af-page:where(:not(.af-network *, .af-cluster *)) { min-width: 0; }"#,
            root,
        ),
    ] {
        let caught = check(dashboard, &format!("{svcmkt}\n{body}"));
        assert!(
            caught.len() == 1 && caught[0].contains(tag),
            "{tag} expected for `{body}`: {caught:?}"
        );
    }
}

/// A Tailwind utility that paints a colour: a palette name (`text-rose-300`, `bg-white`)
/// or an arbitrary colour value (`text-[var(--x)]`, `bg-[#fff]`, `border-[rgb(…)]`).
/// `class_tokens` splits at `(` and `#`, so the arbitrary forms end in `[var`, `[rgb…` or `[`.
fn is_tailwind_colour_utility(token: &str) -> bool {
    const PREFIXES: [&str; 20] = [
        "text-",
        "bg-",
        "border-",
        "border-x-",
        "border-y-",
        "border-s-",
        "border-e-",
        "border-t-",
        "border-r-",
        "border-b-",
        "border-l-",
        "fill-",
        "stroke-",
        "from-",
        "via-",
        "to-",
        "accent-",
        "decoration-",
        "divide-",
        "placeholder-",
    ];
    const PALETTE: [&str; 24] = [
        "slate", "gray", "zinc", "neutral", "stone", "red", "orange", "amber", "yellow", "lime",
        "green", "emerald", "teal", "cyan", "sky", "blue", "indigo", "violet", "purple", "fuchsia",
        "pink", "rose", "white", "black",
    ];
    PREFIXES.iter().any(|prefix| {
        let Some(value) = token.strip_prefix(prefix) else {
            return false;
        };
        if let Some(arbitrary) = value.strip_prefix('[') {
            return arbitrary.is_empty()
                || ["var", "rgb", "hsl", "oklch", "color"]
                    .iter()
                    .any(|kind| arbitrary.starts_with(kind));
        }
        let name = value.split(['-', '/']).next().unwrap_or(value);
        PALETTE.contains(&name)
    })
}

#[test]
fn v2_colour_utility_detection_matches_colours_only() {
    for line in [
        r#"class="text-[var(--af-fg-muted)]""#,
        r#"class="hover:text-rose-300""#,
        r#"class="bg-[#0d121c]""#,
        r#"class="border-l-amber-400/40""#,
        r#"class="bg-white""#,
    ] {
        assert!(class_tokens(line).any(is_tailwind_colour_utility), "{line}");
    }
    for line in [
        r#"class="text-sm text-[13px] text-end border-0 bg-transparent""#,
        r#"class="af-v2-chip border-separate accent-soft to-do""#,
    ] {
        assert!(
            !class_tokens(line).any(is_tailwind_colour_utility),
            "{line}"
        );
    }
}

#[test]
fn v2_templates_forbid_tailwind_radius_and_shadow_utilities() {
    let mut violations = Vec::new();

    for (rel, path) in all_template_rs_files() {
        if rel.ends_with("/tests.rs") || rel.ends_with("_tests.rs") {
            continue;
        }
        let src = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let is_v2_target = rel.contains("tabs/settings/")
            || rel.ends_with("tabs/notifications.rs")
            || src.contains(r#"data-ui="v2""#);
        if !is_v2_target {
            continue;
        }

        // The shared Settings widgets and the File Share directory picker keep their v1 classes for
        // v1 pages in one marked block.
        let shared_widgets = rel.ends_with("tabs/settings/forms.rs")
            || rel.ends_with("tabs/fileshare/directory_picker.rs");
        let mut v1_defaults = false;

        for (idx, line) in src.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("#[cfg(test)]") {
                break;
            }
            if shared_widgets && trimmed.starts_with("// v1-default-classes:") {
                v1_defaults = trimmed.contains(": begin");
                continue;
            }
            if trimmed.starts_with("//") {
                continue;
            }
            let line_no = idx + 1;
            for token in class_tokens(line) {
                if !v1_defaults && is_tailwind_colour_utility(token) {
                    violations.push(format!(
                        "[v2-no-tailwind-colour] frontend-rs/{rel}:{line_no} uses `{token}` in a UI v2 template — colours belong in scoped `[data-ui=\"v2\"]` CSS (see {DESIGN_DOC_REF})"
                    ));
                }
                let forbidden = (token == "rounded" || token.starts_with("rounded-"))
                    || ((token == "shadow" || token.starts_with("shadow-"))
                        && token != "shadow-none")
                    || token.starts_with("bg-gradient-")
                    || token.starts_with("backdrop-")
                    || ((token == "ring" || token.starts_with("ring-")) && token != "ring-0");
                if forbidden {
                    violations.push(format!(
                        "[v2-no-tailwind-chrome] frontend-rs/{rel}:{line_no} uses `{token}` in a UI v2 template — radii, shadows, gradients, blur, and focus rings belong in scoped `[data-ui=\"v2\"]` CSS (see {DESIGN_DOC_REF})"
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "UI v2 template utility contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

// === Settings v2 CSS scope: positive scoping and cross-page exclusions ===
//
// Settings was reviewed on a cascade without the Dashboard and Services/Marketplace CSS. Two rules
// keep it that way whatever the capture coverage: Settings' own selectors name `.af-settings`, and
// every Dashboard or Svc/Mkt selector that could reach the page excludes it at zero specificity.

const SETTINGS_V2_SECTION_MARKERS: &[&str] = &[
    "UI v2 shared additions (Settings B1)",
    "Settings v2: frame & forms (B1)",
    "Settings v2: backups & sso (B5)",
    "Settings v2: FlowAI providers (B3)",
    "Settings v2: general, appearance, updates, metadata (B2)",
    "Settings v2: notifications & security (B4)",
];

const SETTINGS_V2_EXCLUDED_SHARED_MARKERS: &[&str] = &[
    "UI v2 shared additions (Dashboard B1)",
    "UI v2 shared additions (Svc/Mkt B1)",
];

/// Page sections of other redesigns, with the class prefixes that name their own page. A selector
/// that names none of them needs the Settings exclusion.
const SETTINGS_V2_FOREIGN_PAGE_SECTIONS: &[(&str, &[&str])] = &[
    ("Dashboard v2: frame (B1)", &["af-overview", "af-ov-"]),
    ("Dashboard v2: telemetry (B2)", &["af-overview", "af-ov-"]),
    (
        "Dashboard v2: resources and services (B3)",
        &["af-overview", "af-ov-"],
    ),
    (
        "Dashboard v2: history and insights (B4)",
        &["af-overview", "af-ov-"],
    ),
    ("Services v2: dialogs (B3)", &["af-services", "af-svc-"]),
    ("Marketplace v2 (B4)", &["af-marketplace", "af-mkt-"]),
    (
        "Services v2: page and cards (B2)",
        &["af-services", "af-svc-"],
    ),
];

/// Page roots a rule appended after the last Settings section may scope itself to instead of
/// carrying the exclusion. A later page adds its root here when its sections land; Files (McBrowser
/// and File Share) is accepted through `is_files_v2_class`, since most of its selectors are scoped
/// by its `af-fx-`, `af-mcb-` and `af-fs-` classes rather than a root.
const SETTINGS_V2_LATER_PAGE_ROOTS: &[&str] = &[
    "af-flowai",
    "af-overview",
    "af-services",
    "af-marketplace",
    "af-streaming",
    "af-network",
    "af-cluster",
    "af-users",
    "af-quotas",
    "af-audit",
    "af-inbox",
];

/// The one Dashboard shared form that needs no exclusion: it is positively scoped to the Overview
/// root, so it cannot match Settings, Notifications or `af-web-ui` markup mounted there.
const SETTINGS_V2_OVERVIEW_SCOPE: &str = ":where(.af-overview)";
const SETTINGS_V2_ROOT_GUARD: &str = ":where(:not(.af-settings))";
const SETTINGS_V2_ROOT: &str = r#"[data-ui="v2"]"#;
const SETTINGS_V2_DESCENDANT_ARM: &str = ".af-settings *";

/// The simple selectors of a compound, split at top level: `a.b:where(.c)::before` gives
/// `a`, `.b`, `:where(.c)`, `::before`.
fn css_simple_selectors(compound: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut last = 0usize;
    let mut previous = '\0';
    let mut quote: Option<char> = None;
    for (idx, ch) in compound.char_indices() {
        if let Some(open) = quote {
            if ch == open && previous != '\\' {
                quote = None;
            }
            previous = ch;
            continue;
        }
        let starts = depth == 0
            && previous != '\\'
            && (matches!(ch, '.' | '#' | '[') || (ch == ':' && previous != ':'));
        if starts && idx > last {
            parts.push(&compound[last..idx]);
            last = idx;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        previous = ch;
    }
    parts.push(&compound[last..]);
    parts
}

/// The argument of a functional pseudo-class such as `:where(…)`.
fn css_pseudo_argument<'a>(simple: &'a str, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        simple
            .strip_prefix(name)?
            .strip_prefix('(')?
            .strip_suffix(')')
    })
}

/// The subject compound and every ancestor compound of a selector. A compound followed by `+` or
/// `~` is a sibling, not an ancestor.
fn css_subject_and_ancestor_compounds(sel: &str) -> Vec<&str> {
    let sel = sel.trim();
    let compounds = selector_compounds(sel);
    let mut kept = Vec::new();
    let mut cursor = 0usize;
    for (position, compound) in compounds.iter().enumerate() {
        let start = cursor
            + sel[cursor..]
                .find(compound)
                .expect("compound is in selector");
        cursor = start + compound.len();
        let is_subject = position + 1 == compounds.len();
        let sibling = sel[cursor..].trim_start().starts_with(['+', '~']);
        if is_subject || !sibling {
            kept.push(*compound);
        }
    }
    kept
}

/// True when the compound can only match an element with a wanted class: the class is a plain
/// simple selector, or sits in every arm of an `:is()`/`:where()`. `:not()` and `:has()` never count.
fn css_compound_requires_class(compound: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
    css_simple_selectors(compound).into_iter().any(|simple| {
        if let Some(class) = simple.strip_prefix('.') {
            return wanted(class);
        }
        css_pseudo_argument(simple, &[":is", ":where"]).is_some_and(|arms| {
            split_top_level_commas(arms)
                .into_iter()
                .all(|arm| css_selector_requires_class(arm, wanted))
        })
    })
}

fn css_selector_requires_class(sel: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
    css_subject_and_ancestor_compounds(sel)
        .into_iter()
        .any(|compound| css_compound_requires_class(compound, wanted))
}

/// True when a subject or ancestor compound carries both `[data-ui="v2"]` and `qualifier`, in
/// either order and beside other pages' `:where()` forms (Streaming's exclusion).
fn css_v2_compound_has(sel: &str, qualifier: &str) -> bool {
    css_subject_and_ancestor_compounds(sel)
        .into_iter()
        .any(|compound| {
            let simples = css_simple_selectors(compound);
            simples.contains(&SETTINGS_V2_ROOT) && simples.contains(&qualifier)
        })
}

/// True when the selector cannot match anything on the Settings page, by one of the two
/// zero-specificity forms: `:where(:not(.af-settings))` on the `[data-ui="v2"]` compound, or a
/// `:where(:not(…, .af-settings *))` list on the subject compound, before any pseudo-element.
/// The list form does not cover the page root, so it is not accepted when the subject is the
/// `[data-ui]` compound itself.
fn css_selector_excludes_settings(sel: &str) -> bool {
    let compounds = selector_compounds(sel.trim());
    if css_v2_compound_has(sel, SETTINGS_V2_ROOT_GUARD) {
        return true;
    }
    let Some(subject) = compounds.last() else {
        return false;
    };
    if subject.contains("[data-ui") {
        return false;
    }
    css_simple_selectors(subject)
        .into_iter()
        .take_while(|simple| !simple.starts_with("::"))
        .filter_map(|simple| css_pseudo_argument(simple, &[":where"]))
        .filter_map(|inner| css_pseudo_argument(inner.trim(), &[":not"]))
        .any(|list| {
            split_top_level_commas(list)
                .into_iter()
                .any(|arm| arm.trim() == SETTINGS_V2_DESCENDANT_ARM)
        })
}

fn check_settings_v2_css_scope(raw_css: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let stripped = strip_css_comments(raw_css);
    let rules = parse_css_rules(&stripped);

    let mut region = |name: &str| -> Option<(usize, usize)> {
        let start = css_marker_line(raw_css, &format!("/* === {name} === */"));
        let end = css_marker_line(raw_css, &format!("/* === end {name} === */"));
        match (start, end) {
            (Some(start), Some(end)) if start < end => Some((start, end)),
            _ => {
                violations.push(format!(
                    "[settings-v2-section-missing] frontend-rs/styles/input.css has no marker pair for `{name}`"
                ));
                None
            }
        }
    };

    let own: Vec<_> = SETTINGS_V2_SECTION_MARKERS
        .iter()
        .filter_map(|name| region(name))
        .collect();
    let shared: Vec<_> = SETTINGS_V2_EXCLUDED_SHARED_MARKERS
        .iter()
        .filter_map(|name| region(name).map(|lines| (*name, lines)))
        .collect();
    let foreign: Vec<_> = SETTINGS_V2_FOREIGN_PAGE_SECTIONS
        .iter()
        .filter_map(|(name, prefixes)| region(name).map(|lines| (*name, *prefixes, lines)))
        .collect();
    let last_end = own.iter().map(|(_, end)| *end).max().unwrap_or(usize::MAX);

    let inside = |line: usize, (start, end): (usize, usize)| line > start && line < end;
    let settings = |class: &str| class == "af-settings";

    for rule in &rules {
        if rule.at_rules.iter().any(|at| at.contains("keyframes")) {
            continue;
        }
        let line = rule.selector_line;
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let scoped = || css_selector_requires_class(sel, &settings);
            let excluded = || css_selector_excludes_settings(sel);
            if own.iter().any(|lines| inside(line, *lines)) {
                if !scoped() {
                    violations.push(format!(
                        "[settings-v2-unscoped] frontend-rs/styles/input.css:{line} `{sel}` is in a Settings section without a positive `.af-settings` scope"
                    ));
                }
            } else if let Some((name, _)) = shared.iter().find(|(_, lines)| inside(line, *lines)) {
                if !excluded() && !css_v2_compound_has(sel, SETTINGS_V2_OVERVIEW_SCOPE) {
                    violations.push(format!(
                        "[settings-v2-shared-reach] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` can reach Settings: exclude it"
                    ));
                }
            } else if let Some((name, prefixes, _)) =
                foreign.iter().find(|(_, _, lines)| inside(line, *lines))
            {
                let own_page = |class: &str| prefixes.iter().any(|p| class.starts_with(p));
                if !css_selector_requires_class(sel, &own_page) && !excluded() {
                    violations.push(format!(
                        "[settings-v2-page-reach] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` names no page of its own and can reach Settings: exclude it"
                    ));
                }
            } else if line > last_end {
                let later_page = |class: &str| {
                    SETTINGS_V2_LATER_PAGE_ROOTS.contains(&class) || is_files_v2_class(class)
                };
                if !scoped() && !excluded() && !css_selector_requires_class(sel, &later_page) {
                    violations.push(format!(
                        "[settings-v2-after-last-section] frontend-rs/styles/input.css:{line} `{sel}` follows the Settings sections without a page scope or the Settings exclusion"
                    ));
                }
            }
        }
    }
    violations
}

#[test]
fn settings_v2_css_is_scoped_and_other_pages_exclude_it() {
    let violations = check_settings_v2_css_scope(&read_input_css());
    assert!(
        violations.is_empty(),
        "Settings v2 CSS scope violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn settings_v2_scope_guard_rejects_leaks() {
    // A minimal stylesheet with one acceptable rule per region, then one mutation at a time.
    let mut good = String::new();
    for name in SETTINGS_V2_EXCLUDED_SHARED_MARKERS {
        let rule = if name.contains("Dashboard") {
            r#"[data-ui="v2"]:where(:not(.af-settings)) .af-v2-callout { gap: 8px; }
[data-ui="v2"]:where(.af-overview) .af-v2-facts { gap: 8px; }
[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)) .af-v2-seg { gap: 8px; }
[data-ui="v2"]:where(:not(.af-streaming)):where(.af-overview) .af-v2-facts dt { gap: 8px; }
[data-ui="v2"] .af-btn:where(:not(.af-services *, .af-settings *))::before { gap: 8px; }
@keyframes af-v2-fade { from { opacity: 0; } 50% { opacity: 0.5; } to { opacity: 1; } }"#
        } else {
            r#"[data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-overview *, .af-settings *)) { gap: 8px; }"#
        };
        good.push_str(&format!(
            "/* === {name} === */\n{rule}\n/* === end {name} === */\n"
        ));
    }
    for (name, prefixes) in SETTINGS_V2_FOREIGN_PAGE_SECTIONS {
        let root = prefixes[0];
        good.push_str(&format!(
            "/* === {name} === */\n[data-ui=\"v2\"] .{root} .af-btn {{ gap: 8px; }}\n[data-ui=\"v2\"]:where(:not(.af-settings)) .af-topology-root {{ gap: 8px; }}\n/* === end {name} === */\n"
        ));
    }
    for name in SETTINGS_V2_SECTION_MARKERS {
        good.push_str(&format!(
            "/* === {name} === */\n[data-ui=\"v2\"]:where(.af-settings) .af-btn {{ gap: 8px; }}\nhtml[data-touch-mode=\"true\"] [data-ui=\"v2\"].af-settings :is(.af-btn, a) {{ gap: 8px; }}\n:is(.af-settings .af-input, .af-settings select) {{ gap: 8px; }}\n/* === end {name} === */\n"
        ));
    }
    assert_eq!(check_settings_v2_css_scope(&good), Vec::<String>::new());

    let insert_after = |marker: &str, rule: &str| {
        good.replacen(
            &format!("/* === {marker} === */\n"),
            &format!("/* === {marker} === */\n{rule} {{ gap: 8px; }}\n"),
            1,
        )
    };
    let shared_dashboard = SETTINGS_V2_EXCLUDED_SHARED_MARKERS[0];
    let shared_svcmkt = SETTINGS_V2_EXCLUDED_SHARED_MARKERS[1];
    let own = SETTINGS_V2_SECTION_MARKERS[1];
    let page = "Dashboard v2: resources and services (B3)";
    let after_last = |rule: &str| format!("{good}{rule} {{ gap: 8px; }}\n");

    // So is Network and Cluster's, in each of its positively scoped root forms.
    let network_cluster = r#"[data-ui="v2"]:where(.af-network, .af-cluster) .af-btn { gap: 8px; }
[data-ui="v2"].af-network .af-v2-facts, [data-ui="v2"].af-cluster .af-menu { gap: 8px; }
"#;
    assert_eq!(
        check_settings_v2_css_scope(&format!("{network_cluster}{good}{network_cluster}")),
        Vec::<String>::new()
    );

    // Files' positively scoped CSS after the Settings sections is accepted, by its root or by a
    // Files-only class.
    let files = r#"[data-ui="v2"].af-files .af-btn { gap: 8px; }
[data-ui="v2"] .af-fx-selbar .af-v2-btn, [data-ui="v2"].af-mcb [data-mcb-list-region]:focus { gap: 8px; }
html[data-touch-mode="true"] [data-ui="v2"] :is(.af-fs-name, .af-fs-links-bar .af-v2-icon-btn) { gap: 8px; }
"#;
    assert_eq!(
        check_settings_v2_css_scope(&format!("{good}{files}")),
        Vec::<String>::new()
    );

    // Streaming's positively scoped CSS before and after the Settings sections is accepted.
    let streaming = r#"[data-ui="v2"]:where(.af-streaming) .af-btn { gap: 8px; }
"#;
    assert_eq!(
        check_settings_v2_css_scope(&format!("{streaming}{good}{streaming}")),
        Vec::<String>::new()
    );

    let cases = [
        // Streaming's exclusion alone does not keep a shared rule off Settings.
        (
            insert_after(
                shared_dashboard,
                r#"[data-ui="v2"]:where(:not(.af-streaming)) .af-btn"#,
            ),
            "[settings-v2-shared-reach]",
        ),
        // A removed exclusion in each shared block, in either form.
        (
            insert_after(shared_dashboard, r#"[data-ui="v2"] .af-v2-callout"#),
            "[settings-v2-shared-reach]",
        ),
        (
            insert_after(
                shared_svcmkt,
                r#"[data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-overview *))"#,
            ),
            "[settings-v2-shared-reach]",
        ),
        // A bare `:not()` adds specificity; a descendant arm cannot exclude the page root.
        (
            insert_after(
                shared_dashboard,
                r#"[data-ui="v2"]:not(.af-settings) .af-btn"#,
            ),
            "[settings-v2-shared-reach]",
        ),
        (
            insert_after(
                shared_dashboard,
                r#"[data-ui="v2"]:where(:not(.af-settings *))"#,
            ),
            "[settings-v2-shared-reach]",
        ),
        // A page-section selector that names no page of its own.
        (
            insert_after(page, r#"[data-ui="v2"] .af-topology-root"#),
            "[settings-v2-page-reach]",
        ),
        // An `:is()` with one arm outside Settings.
        (
            insert_after(own, r#"[data-ui="v2"] :is(.af-settings .af-btn, .af-menu)"#),
            "[settings-v2-unscoped]",
        ),
        (
            insert_after(
                own,
                r#"[data-ui="v2"]:is(.af-settings, .af-flowai) .af-btn"#,
            ),
            "[settings-v2-unscoped]",
        ),
        // `:not(.af-settings)` on the subject, a sibling compound, and no scope at all.
        (
            insert_after(own, r#"[data-ui="v2"] .af-btn:not(.af-settings)"#),
            "[settings-v2-unscoped]",
        ),
        (
            insert_after(own, r#".af-settings ~ .af-btn"#),
            "[settings-v2-unscoped]",
        ),
        (
            after_last(r#"[data-ui="v2"] .af-btn"#),
            "[settings-v2-after-last-section]",
        ),
    ];
    for (css, tag) in cases {
        let caught = check_settings_v2_css_scope(&css);
        assert!(
            caught.len() == 1 && caught[0].contains(tag),
            "{tag} expected: {caught:?}"
        );
    }
}

// === Files v2 CSS scope: positive scoping and cross-page exclusions ===
//
// McBrowser and File Share ("Files") were reviewed on a cascade of the v1 stylesheet, the UI v2
// foundation and their own sections only. Two rules keep it that way whatever the capture coverage:
// every Files selector requires a class only Files renders, and every selector of another redesigned
// page that could reach Files either requires that page's own class or excludes Files at zero
// specificity. FlowAI's sections are not listed: their selectors name FlowAI-only classes and no
// page section of theirs is shared.

const FILES_V2_SECTION_MARKERS: &[&str] = &[
    "Files v2 — shared kit (B1)",
    "Files v2 — McBrowser workspace (B1)",
    "Files v2 — Admin screens (B3)",
    "Files v2 — File Share (B4)",
    "Files v2 — McBrowser overlays (B2)",
];

/// Positively scoped sections of other pages, with the class prefixes that scope them. A selector
/// there needs one of them (as a plain class of a subject or ancestor compound, or in every arm of
/// an `:is()`/`:where()`), or the Files exclusion.
const FILES_V2_SCOPED_PAGE_SECTIONS: &[(&str, &[&str])] = &[
    (
        "UI v2 shared additions (Streaming B1)",
        &["af-streaming", "af-st-"],
    ),
    ("Streaming v2: frame (B1)", &["af-streaming", "af-st-"]),
    (
        "Streaming v2: history & administration (B4)",
        &["af-streaming", "af-st-"],
    ),
    (
        "Streaming v2: sessions & drawer (B2)",
        &["af-streaming", "af-st-"],
    ),
    (
        "Streaming v2: library, tasks, connections, trends (B3)",
        &["af-streaming", "af-st-"],
    ),
    (
        "UI v2 data primitives (NC-B1)",
        &["af-network", "af-cluster"],
    ),
    (
        "UI v2 skin for shared primitives (NC-B1)",
        &["af-network", "af-cluster"],
    ),
    (
        "Network v2: frame, summary, WireGuard, diagnostics (NC-B2)",
        &["af-network", "af-cluster"],
    ),
    (
        "Cluster v2: transcoding, grants, storage (NC-B5)",
        &["af-network", "af-cluster"],
    ),
    (
        "Cluster v2: frame, summary, peers, pairing (NC-B4)",
        &["af-network", "af-cluster"],
    ),
    (
        "Network v2: Tailscale, external access, Outline (NC-B3)",
        &["af-network", "af-cluster"],
    ),
    ("UI v2 shared additions (Settings B1)", &["af-settings"]),
    ("Settings v2: frame & forms (B1)", &["af-settings"]),
    ("Settings v2: backups & sso (B5)", &["af-settings"]),
    ("Settings v2: FlowAI providers (B3)", &["af-settings"]),
    (
        "Settings v2: general, appearance, updates, metadata (B2)",
        &["af-settings"],
    ),
    (
        "Settings v2: notifications & security (B4)",
        &["af-settings"],
    ),
];

/// Network and Cluster's three selectors whose `:is()` also lists `[data-layout="data"]`. They need
/// no Files exclusion while no template renders `data-layout` (checked by the guard).
const FILES_V2_INERT_DATA_LAYOUT_SELECTORS: &[&str] = &[
    r#"[data-ui="v2"]:where(:not(.af-streaming)).af-page:is(.af-network, .af-cluster, [data-layout="data"])"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)).af-page:is(.af-network, .af-cluster, [data-layout="data"]) > :is( .af-v2-page-head, .af-v2-strip, .af-v2-tabs, .af-tabs-scroll, .af-v2-callout, .af-v2-section, [role="tabpanel"] )"#,
    r#"[data-ui="v2"]:where(:not(.af-streaming)):is(.af-network, .af-cluster, [data-layout="data"]) .af-menu"#,
];

const FILES_V2_ROOT_GUARD: &str = ":where(:not(.af-files))";
const FILES_V2_DESCENDANT_ARM: &str = ".af-files *";

/// Classes only the Files pages render: the page roots (`af-files`, McBrowser's `af-mcb`, File Share's
/// `af-fs`) and the `af-fx-` (files explorer), `af-mcb-` and `af-fs-` prefixes.
fn is_files_v2_class(class: &str) -> bool {
    matches!(class, "af-files" | "af-mcb" | "af-fs")
        || ["af-fx-", "af-mcb-", "af-fs-"]
            .iter()
            .any(|prefix| class.starts_with(prefix))
}

/// True when the selector cannot match anything on the Files pages, by one of Settings' two
/// zero-specificity forms: `:where(:not(.af-files))` on the `[data-ui="v2"]` compound, or a
/// `:where(:not(…, .af-files *))` list on the subject compound, before any pseudo-element. The list
/// form does not cover the page root, so it is not accepted when the subject is the `[data-ui]`
/// compound itself.
fn css_selector_excludes_files(sel: &str) -> bool {
    if css_v2_compound_has(sel, FILES_V2_ROOT_GUARD) {
        return true;
    }
    let compounds = selector_compounds(sel.trim());
    let Some(subject) = compounds.last() else {
        return false;
    };
    if subject.contains("[data-ui") {
        return false;
    }
    css_simple_selectors(subject)
        .into_iter()
        .take_while(|simple| !simple.starts_with("::"))
        .filter_map(|simple| css_pseudo_argument(simple, &[":where"]))
        .filter_map(|inner| css_pseudo_argument(inner.trim(), &[":not"]))
        .any(|list| {
            split_top_level_commas(list)
                .into_iter()
                .any(|arm| arm.trim() == FILES_V2_DESCENDANT_ARM)
        })
}

fn check_files_v2_css_scope(raw_css: &str, templates_render_data_layout: bool) -> Vec<String> {
    let mut violations = Vec::new();
    let stripped = strip_css_comments(raw_css);
    let rules = parse_css_rules(&stripped);

    let mut region = |name: &str| -> Option<(usize, usize)> {
        let start = css_marker_line(raw_css, &format!("/* === {name} === */"));
        let end = css_marker_line(raw_css, &format!("/* === end {name} === */"));
        match (start, end) {
            (Some(start), Some(end)) if start < end => Some((start, end)),
            _ => {
                violations.push(format!(
                    "[files-v2-section-missing] frontend-rs/styles/input.css has no marker pair for `{name}`"
                ));
                None
            }
        }
    };

    let own: Vec<_> = FILES_V2_SECTION_MARKERS
        .iter()
        .filter_map(|name| region(name))
        .collect();
    let shared: Vec<_> = SETTINGS_V2_EXCLUDED_SHARED_MARKERS
        .iter()
        .filter_map(|name| region(name).map(|lines| (*name, lines)))
        .collect();
    let foreign: Vec<_> = SETTINGS_V2_FOREIGN_PAGE_SECTIONS
        .iter()
        .filter_map(|(name, prefixes)| region(name).map(|lines| (*name, *prefixes, lines)))
        .collect();
    let scoped: Vec<_> = FILES_V2_SCOPED_PAGE_SECTIONS
        .iter()
        .filter_map(|(name, prefixes)| region(name).map(|lines| (*name, *prefixes, lines)))
        .collect();
    let last_end = own.iter().map(|(_, end)| *end).max().unwrap_or(usize::MAX);

    let inside = |line: usize, (start, end): (usize, usize)| line > start && line < end;
    let inert = |sel: &str| {
        !templates_render_data_layout
            && FILES_V2_INERT_DATA_LAYOUT_SELECTORS
                .contains(&normalize_selector_whitespace(sel).as_str())
    };

    for rule in &rules {
        if rule.at_rules.iter().any(|at| at.contains("keyframes")) {
            continue;
        }
        let line = rule.selector_line;
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let files_scoped = || css_selector_requires_class(sel, &is_files_v2_class);
            let excluded = || css_selector_excludes_files(sel);
            if own.iter().any(|lines| inside(line, *lines)) {
                if !files_scoped() {
                    violations.push(format!(
                        "[files-v2-unscoped] frontend-rs/styles/input.css:{line} `{sel}` is in a Files section without a class only Files renders (`.af-files`, `.af-mcb`, `.af-fs`, `af-fx-*`, `af-mcb-*`, `af-fs-*`)"
                    ));
                }
            } else if let Some((name, _)) = shared.iter().find(|(_, lines)| inside(line, *lines)) {
                if !excluded() && !css_v2_compound_has(sel, SETTINGS_V2_OVERVIEW_SCOPE) {
                    violations.push(format!(
                        "[files-v2-shared-reach] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` can reach Files: exclude it"
                    ));
                }
            } else if let Some((name, prefixes, _)) = foreign
                .iter()
                .chain(scoped.iter())
                .find(|(_, _, lines)| inside(line, *lines))
            {
                let own_page = |class: &str| prefixes.iter().any(|p| class.starts_with(p));
                if !css_selector_requires_class(sel, &own_page) && !excluded() && !inert(sel) {
                    violations.push(format!(
                        "[files-v2-page-reach] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` names no page of its own and can reach Files: exclude it"
                    ));
                }
            } else if line > last_end {
                let later_page = |class: &str| {
                    SETTINGS_V2_LATER_PAGE_ROOTS.contains(&class) || class == "af-settings"
                };
                if !files_scoped() && !excluded() && !css_selector_requires_class(sel, &later_page)
                {
                    violations.push(format!(
                        "[files-v2-after-last-section] frontend-rs/styles/input.css:{line} `{sel}` follows the Files sections without a page scope or the Files exclusion"
                    ));
                }
            }
        }
    }
    violations
}

/// Whether any template sets a `data-layout` attribute, which would wake the three inert Network
/// and Cluster selectors.
fn templates_render_data_layout() -> bool {
    all_template_rs_files().into_iter().any(|(_, path)| {
        fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
            .contains("data-layout")
    })
}

#[test]
fn files_v2_css_is_scoped_and_other_pages_exclude_it() {
    let violations = check_files_v2_css_scope(&read_input_css(), templates_render_data_layout());
    assert!(
        violations.is_empty(),
        "Files v2 CSS scope violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn files_v2_scope_guard_rejects_leaks() {
    // A minimal stylesheet with acceptable rules in every region, then one mutation at a time.
    let mut good = String::new();
    for name in SETTINGS_V2_EXCLUDED_SHARED_MARKERS {
        let rule = if name.contains("Dashboard") {
            r#"[data-ui="v2"]:where(:not(.af-settings)):where(:not(.af-files)) .af-v2-callout { gap: 8px; }
[data-ui="v2"]:where(.af-overview) .af-v2-facts { gap: 8px; }
[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)):where(:not(.af-files)) .af-v2-seg { gap: 8px; }
[data-ui="v2"] .af-btn:where(:not(.af-services *, .af-settings *, .af-files *))::before { gap: 8px; }
@keyframes af-v2-fade { from { opacity: 0; } to { opacity: 1; } }"#
        } else {
            r#"[data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-settings *, .af-files *)) { gap: 8px; }"#
        };
        good.push_str(&format!(
            "/* === {name} === */\n{rule}\n/* === end {name} === */\n"
        ));
    }
    for (name, prefixes) in SETTINGS_V2_FOREIGN_PAGE_SECTIONS
        .iter()
        .chain(FILES_V2_SCOPED_PAGE_SECTIONS)
    {
        let root = prefixes[0];
        good.push_str(&format!(
            "/* === {name} === */\n[data-ui=\"v2\"] .{root} .af-btn {{ gap: 8px; }}\n[data-ui=\"v2\"]:where(.{root}) .af-menu {{ gap: 8px; }}\n[data-ui=\"v2\"]:where(:not(.af-files)) .af-topology-root {{ gap: 8px; }}\n/* === end {name} === */\n"
        ));
    }
    for name in FILES_V2_SECTION_MARKERS {
        good.push_str(&format!(
            "/* === {name} === */\n[data-ui=\"v2\"].af-files .af-btn {{ gap: 8px; }}\n[data-ui=\"v2\"] .af-fx-selbar .af-v2-btn {{ gap: 8px; }}\n[data-ui=\"v2\"].af-mcb [data-mcb-list-region]:focus {{ gap: 8px; }}\nhtml[data-touch-mode=\"true\"] [data-ui=\"v2\"] :is(.af-fs-name, .af-fs-links-bar .af-v2-icon-btn) {{ gap: 8px; }}\n/* === end {name} === */\n"
        ));
    }
    assert_eq!(check_files_v2_css_scope(&good, false), Vec::<String>::new());

    // Network and Cluster's `[data-layout="data"]` selectors pass only while nothing renders it.
    let nc = "UI v2 data primitives (NC-B1)";
    let with_inert = good.replacen(
        &format!("/* === {nc} === */\n"),
        &format!(
            "/* === {nc} === */\n{} {{ gap: 8px; }}\n",
            FILES_V2_INERT_DATA_LAYOUT_SELECTORS[2]
        ),
        1,
    );
    assert_eq!(
        check_files_v2_css_scope(&with_inert, false),
        Vec::<String>::new()
    );
    let woken = check_files_v2_css_scope(&with_inert, true);
    assert!(
        woken.len() == 1 && woken[0].contains("[files-v2-page-reach]"),
        "{woken:?}"
    );

    let insert_after = |marker: &str, rule: &str| {
        good.replacen(
            &format!("/* === {marker} === */\n"),
            &format!("/* === {marker} === */\n{rule} {{ gap: 8px; }}\n"),
            1,
        )
    };
    let shared_dashboard = SETTINGS_V2_EXCLUDED_SHARED_MARKERS[0];
    let shared_svcmkt = SETTINGS_V2_EXCLUDED_SHARED_MARKERS[1];
    let own = FILES_V2_SECTION_MARKERS[1];
    let page = "Dashboard v2: resources and services (B3)";
    let streaming = "Streaming v2: frame (B1)";
    let settings = "UI v2 shared additions (Settings B1)";
    let after_last = |rule: &str| format!("{good}{rule} {{ gap: 8px; }}\n");

    let cases = [
        // Settings' and Streaming's exclusions alone do not keep a shared rule off Files.
        (
            insert_after(
                shared_dashboard,
                r#"[data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)) .af-btn"#,
            ),
            "[files-v2-shared-reach]",
        ),
        (
            insert_after(
                shared_svcmkt,
                r#"[data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-settings *))"#,
            ),
            "[files-v2-shared-reach]",
        ),
        // A bare `:not()` adds specificity; a descendant arm cannot exclude the page root.
        (
            insert_after(shared_dashboard, r#"[data-ui="v2"]:not(.af-files) .af-btn"#),
            "[files-v2-shared-reach]",
        ),
        (
            insert_after(
                shared_dashboard,
                r#"[data-ui="v2"]:where(:not(.af-files *))"#,
            ),
            "[files-v2-shared-reach]",
        ),
        // A page-section selector that names no page of its own, in a Dashboard section and in a
        // positively scoped Streaming or Settings section.
        (
            insert_after(page, r#"[data-ui="v2"] .af-topology-root"#),
            "[files-v2-page-reach]",
        ),
        (
            insert_after(streaming, r#"[data-ui="v2"] .af-v2-panel"#),
            "[files-v2-page-reach]",
        ),
        (
            insert_after(
                settings,
                r#"[data-ui="v2"] :is(.af-settings .af-btn, .af-menu)"#,
            ),
            "[files-v2-page-reach]",
        ),
        // A Files selector without a Files-only class: no scope, an `:is()` arm outside Files, a
        // `:not()` subject, and a sibling compound.
        (
            insert_after(own, r#"[data-ui="v2"] .af-v2-btn"#),
            "[files-v2-unscoped]",
        ),
        (
            insert_after(own, r#"[data-ui="v2"] :is(.af-fx-cb, .af-menu)"#),
            "[files-v2-unscoped]",
        ),
        (
            insert_after(own, r#"[data-ui="v2"] .af-btn:not(.af-files)"#),
            "[files-v2-unscoped]",
        ),
        (
            insert_after(own, r#".af-fx-selbar ~ .af-btn"#),
            "[files-v2-unscoped]",
        ),
        (
            after_last(r#"[data-ui="v2"] .af-btn"#),
            "[files-v2-after-last-section]",
        ),
    ];
    for (css, tag) in cases {
        let caught = check_files_v2_css_scope(&css, false);
        assert!(
            caught.len() == 1 && caught[0].contains(tag),
            "{tag} expected: {caught:?}"
        );
    }
}

#[test]
fn v2_shared_addition_primitives_are_present_and_scoped() {
    let css = strip_css_comments(&read_input_css());
    let rules = parse_css_rules(&css);
    let required = [
        ".af-v2-panel--pad",
        ".af-v2-panel-head",
        ".af-v2-section-head",
        ".af-v2-stats",
        ".af-v2-stat",
        ".af-v2-meter",
        ".af-v2-stack",
        ".af-v2-legend",
        ".af-v2-facts",
        ".af-v2-rows",
        ".af-v2-callout",
        ".af-v2-avatar",
        ".af-v2-field",
        ".af-v2-select",
        ".af-v2-switch",
        ".af-v2-disclosure",
        ".af-v2-table",
        ".af-v2-code",
        ".af-v2-toolbar",
        ".af-v2-intro",
        ".af-v2-pager",
        ".af-v2-note",
        ".af-v2-sheet-head",
        ".af-v2-sheet-section",
        ".af-v2-filters",
        ".af-v2-row-sel",
    ];
    let mut found: BTreeSet<&str> = BTreeSet::new();
    for rule in &rules {
        if !rule.at_rules.iter().any(|at| at == "@layer components") {
            continue;
        }
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if is_v2_scoped_selector(sel) {
                for &prim in &required {
                    if line_has_token_boundary(sel, prim) {
                        found.insert(prim);
                    }
                }
            }
        }
    }
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|prim| !found.contains(prim))
        .collect();
    assert!(
        missing.is_empty(),
        "Missing scoped UI v2 shared addition primitives in @layer components: {missing:?} (see {DESIGN_DOC_REF})"
    );
}

// --- Users, Quotas and Audit (D53, D59): nightly's shared skins exclude the admin pages ---
//
// The admin pages were designed and reviewed without the Dashboard's and Services/Marketplace's
// shared CSS, like Network, Cluster, Settings and Files. They follow Settings' and Files' convention:
// every selector Settings and Files exclude also excludes `.af-users`, `.af-quotas` and `.af-audit`,
// in the same form, right after Files' exclusion (D59) and at zero added specificity, so Settings'
// Overview-scoped exceptions stay exceptions here too. FlowAI's page CSS has five selectors written
// to reach other pages (they carry Streaming's exclusion); they exclude the admin pages too, beside
// Streaming's exclusion.

/// The admin pages' root exclusion, written right after the partner's on the same
/// `[data-ui="v2"]` compound (after Files', which follows Settings', in Settings' blocks).
const ADMIN_V2_ROOT_GUARD: &str = ":where(:not(.af-users, .af-quotas, .af-audit))";
/// The admin pages' arms, right after Settings' and Files' in a `:where(:not(…))` list the subject
/// carries.
const ADMIN_V2_DESCENDANT_ARMS: [&str; 3] = [".af-users *", ".af-quotas *", ".af-audit *"];
const ADMIN_V2_STREAMING_GUARD: &str = ":where(:not(.af-streaming))";

/// Whose exclusion the admin exclusion sits beside in a block.
#[derive(Clone, Copy, PartialEq)]
enum AdminV2Partner {
    /// Settings' and Files' two forms: `:where(:not(.af-settings)):where(:not(.af-files))` on the
    /// root compound, or `.af-settings *, .af-files *` in a subject list.
    SettingsFiles,
    /// Streaming's root form only (FlowAI's page CSS, which Settings does not exclude).
    Streaming,
}

/// The blocks that carry the admin exclusion, with the pinned number of selectors per form:
/// (start marker, end marker, partner, root form, list form).
const ADMIN_V2_EXCLUDED_BLOCKS: [(&str, &str, AdminV2Partner, usize, usize); 6] = [
    (
        "/* === FlowAI v2: transcript, composer, welcome (B3) === */",
        "/* === end FlowAI v2 (B3) === */",
        AdminV2Partner::Streaming,
        0,
        0,
    ),
    (
        "/* === UI v2 shared additions (Dashboard B1) === */",
        "/* === end UI v2 shared additions (Dashboard B1) === */",
        AdminV2Partner::SettingsFiles,
        142,
        82,
    ),
    (
        "/* === Dashboard v2: resources and services (B3) === */",
        "/* === end Dashboard v2: resources and services (B3) === */",
        AdminV2Partner::SettingsFiles,
        119,
        0,
    ),
    (
        "/* === UI v2 shared additions (Svc/Mkt B1) === */",
        "/* === end UI v2 shared additions (Svc/Mkt B1) === */",
        AdminV2Partner::SettingsFiles,
        0,
        313,
    ),
    (
        "/* === Services v2: dialogs (B3) === */",
        "/* === end Services v2: dialogs (B3) === */",
        AdminV2Partner::SettingsFiles,
        3,
        0,
    ),
    (
        "/* === Marketplace v2 (B4) === */",
        "/* === end Marketplace v2 (B4) === */",
        AdminV2Partner::SettingsFiles,
        3,
        0,
    ),
];

/// True when a subject `:where(:not(…))` list, before any pseudo-element, holds `arm`.
fn css_subject_list_has_arm(sel: &str, arm: &str) -> bool {
    let compounds = selector_compounds(sel.trim());
    let Some(subject) = compounds.last() else {
        return false;
    };
    css_simple_selectors(subject)
        .into_iter()
        .take_while(|simple| !simple.starts_with("::"))
        .filter_map(|simple| css_pseudo_argument(simple, &[":where"]))
        .filter_map(|inner| css_pseudo_argument(inner.trim(), &[":not"]))
        .any(|list| {
            split_top_level_commas(list)
                .into_iter()
                .any(|listed| listed.trim() == arm)
        })
}

/// The admin exclusion a selector carries: `Some(true)` for `ADMIN_V2_ROOT_GUARD` on a
/// `[data-ui="v2"]` compound, `Some(false)` for all three arms in a subject `:where(:not(…))` list
/// (before any pseudo-element), `None` for neither. The second value says whether it sits right
/// after the partner's exclusion in the same form (D59: after Files', which follows Settings').
fn admin_v2_exclusion_form(sel: &str, partner: AdminV2Partner) -> (Option<bool>, bool) {
    if css_v2_compound_has(sel, ADMIN_V2_ROOT_GUARD) {
        let guard = match partner {
            AdminV2Partner::SettingsFiles => {
                format!("{SETTINGS_V2_ROOT_GUARD}{FILES_V2_ROOT_GUARD}")
            }
            AdminV2Partner::Streaming => ADMIN_V2_STREAMING_GUARD.to_string(),
        };
        return (
            Some(true),
            sel.contains(&format!("{guard}{ADMIN_V2_ROOT_GUARD}")),
        );
    }
    if ADMIN_V2_DESCENDANT_ARMS
        .iter()
        .all(|arm| css_subject_list_has_arm(sel, arm))
    {
        let arms = format!(
            "{SETTINGS_V2_DESCENDANT_ARM}, {FILES_V2_DESCENDANT_ARM}, {}",
            ADMIN_V2_DESCENDANT_ARMS.join(", ")
        );
        let paired =
            partner == AdminV2Partner::SettingsFiles && selector_subject(sel).contains(&arms);
        return (Some(false), paired);
    }
    (None, false)
}

fn check_admin_v2_exclusions(
    raw_css: &str,
    pinned: &[(&str, &str, AdminV2Partner, usize, usize)],
) -> Vec<String> {
    let mut violations = Vec::new();
    let stripped = strip_css_comments(raw_css);
    let rules = parse_css_rules(&stripped);
    let mut blocks = Vec::new();
    for &(start_marker, end_marker, partner, root_form, list_form) in pinned {
        match (
            css_marker_line(raw_css, start_marker),
            css_marker_line(raw_css, end_marker),
        ) {
            (Some(start), Some(end)) if start < end => {
                blocks.push((start_marker, start, end, partner, root_form, list_form))
            }
            _ => violations.push(format!(
                "[admin-v2-exclusion-section-missing] frontend-rs/styles/input.css has no marker pair `{start_marker}` .. `{end_marker}`"
            )),
        }
    }
    let mut found = vec![(0usize, 0usize); blocks.len()];
    let admin_class = |text: &str| {
        [".af-users", ".af-quotas", ".af-audit"]
            .iter()
            .any(|class| line_has_token_boundary(text, class))
    };
    for rule in &rules {
        if rule.at_rules.iter().any(|at| at.contains("keyframes")) {
            continue;
        }
        let line = rule.selector_line;
        let block = blocks
            .iter()
            .position(|&(_, start, end, ..)| line > start && line < end);
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let partner = block.map_or(AdminV2Partner::SettingsFiles, |at| blocks[at].3);
            let (form, paired) = admin_v2_exclusion_form(sel, partner);
            // Any mention of an admin root besides the recognised form: a bare `:not()` (adds
            // specificity), an exclusion on an ancestor or after a pseudo-element (excludes
            // nothing on the subject), or a positive scope that does not belong in another
            // page's CSS.
            let rest = match form {
                Some(true) => sel.replace(ADMIN_V2_ROOT_GUARD, ""),
                Some(false) => sel.replace(&ADMIN_V2_DESCENDANT_ARMS.join(", "), ""),
                None => sel.to_string(),
            };
            let Some(at) = block else {
                // Outside these blocks the admin pages exclude nothing: their own sections scope
                // themselves positively and every other page's CSS is scoped to its own root.
                if form.is_some() {
                    violations.push(format!(
                        "[admin-v2-exclusion-stray] frontend-rs/styles/input.css:{line} `{sel}` carries the admin exclusion outside the blocks that pin it"
                    ));
                }
                continue;
            };
            let name = blocks[at].0;
            if admin_class(&rest) {
                violations.push(format!(
                    "[admin-v2-exclusion-form] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` names `.af-users`, `.af-quotas` or `.af-audit` outside the zero-specificity forms"
                ));
            }
            let (partner_excludes, partner_name, list_hint) = match partner {
                AdminV2Partner::SettingsFiles => (
                    css_selector_excludes_settings(sel) || css_selector_excludes_files(sel),
                    "Settings and Files",
                    format!(
                        ", or `{}` right after `{SETTINGS_V2_DESCENDANT_ARM}, {FILES_V2_DESCENDANT_ARM}`",
                        ADMIN_V2_DESCENDANT_ARMS.join(", ")
                    ),
                ),
                AdminV2Partner::Streaming => (
                    css_v2_compound_has(sel, ADMIN_V2_STREAMING_GUARD),
                    "Streaming",
                    String::new(),
                ),
            };
            match (partner_excludes, form) {
                (true, Some(root_form)) if paired => {
                    if root_form {
                        found[at].0 += 1;
                    } else {
                        found[at].1 += 1;
                    }
                }
                (true, None) => violations.push(format!(
                    "[admin-v2-exclusion-missing] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` excludes {partner_name} but can reach Users, Quotas or Audit: add `{ADMIN_V2_ROOT_GUARD}` right after its root exclusions{list_hint}"
                )),
                (_, Some(_)) => violations.push(format!(
                    "[admin-v2-exclusion-unpaired] frontend-rs/styles/input.css:{line} `{sel}` in `{name}` excludes the admin pages, but not right beside the {partner_name} exclusion in the same form"
                )),
                (false, None) => {}
            }
        }
    }
    for (at, &(name, _, _, _, root_form, list_form)) in blocks.iter().enumerate() {
        let (roots, lists) = found[at];
        if (roots, lists) != (root_form, list_form) {
            violations.push(format!(
                "[admin-v2-exclusion-inventory] `{name}` has {roots} root-form and {lists} list-form admin exclusions; pinned {root_form} and {list_form}"
            ));
        }
    }
    violations
}

#[test]
fn admin_v2_exclusions_keep_shared_skins_off_users_quotas_and_audit() {
    let violations = check_admin_v2_exclusions(&read_input_css(), &ADMIN_V2_EXCLUDED_BLOCKS);
    assert!(
        violations.is_empty(),
        "admin v2 exclusion violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn admin_v2_exclusion_check_rejects_missing_unpaired_and_stray_exclusions() {
    let pinned = [
        (
            "/* === FlowAI v2: transcript, composer, welcome (B3) === */",
            "/* === end FlowAI v2 (B3) === */",
            AdminV2Partner::Streaming,
            1,
            0,
        ),
        (
            "/* === UI v2 shared additions (Dashboard B1) === */",
            "/* === end UI v2 shared additions (Dashboard B1) === */",
            AdminV2Partner::SettingsFiles,
            2,
            1,
        ),
        (
            "/* === UI v2 shared additions (Svc/Mkt B1) === */",
            "/* === end UI v2 shared additions (Svc/Mkt B1) === */",
            AdminV2Partner::SettingsFiles,
            0,
            1,
        ),
    ];
    let wrap = |flowai: &str, dashboard: &str, svcmkt: &str, after: &str| {
        format!(
            "/* === FlowAI v2: transcript, composer, welcome (B3) === */\n@layer components {{\n{flowai}\n}}\n/* === end FlowAI v2 (B3) === */\n/* === UI v2 shared additions (Dashboard B1) === */\n@layer components {{\n{dashboard}\n}}\n/* === end UI v2 shared additions (Dashboard B1) === */\n/* === UI v2 shared additions (Svc/Mkt B1) === */\n@layer components {{\n{svcmkt}\n}}\n/* === end UI v2 shared additions (Svc/Mkt B1) === */\n@layer components {{\n{after}\n}}\n"
        )
    };
    let flowai = r#"  [data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-facts { gap: 0; }
  [data-ui="v2"] .af-v2-fact { flex: 1 1 auto; }"#;
    let dashboard = r#"  [data-ui="v2"]:where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-callout { gap: 8px; }
  [data-ui="v2"]:where(:not(.af-streaming)):where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-seg { gap: 8px; }
  [data-ui="v2"]:where(:not(.af-streaming)):where(.af-overview) .af-v2-facts dt { gap: 8px; }
  [data-ui="v2"] .af-btn:where(:not(.af-services *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))::before { gap: 8px; }"#;
    let svcmkt = r#"  [data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { gap: 8px; }"#;
    let after =
        r#"  [data-ui="v2"]:where(.af-users, .af-quotas, .af-audit) .af-v2-chip { gap: 8px; }"#;
    let ok = check_admin_v2_exclusions(&wrap(flowai, dashboard, svcmkt, after), &pinned);
    assert!(ok.is_empty(), "the excluded fixture must pass: {ok:?}");

    let missing = "[admin-v2-exclusion-missing]";
    let unpaired = "[admin-v2-exclusion-unpaired]";
    let form = "[admin-v2-exclusion-form]";
    let stray = "[admin-v2-exclusion-stray]";
    let inventory = "[admin-v2-exclusion-inventory]";
    let cases: [(&str, &str, &str, &[&str]); 13] = [
        // One exclusion dropped: root form after Files', list form, one arm, beside Streaming's.
        (
            r#":where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-callout"#,
            r#":where(:not(.af-settings)):where(:not(.af-files)) .af-v2-callout"#,
            "dashboard",
            &[missing, inventory],
        ),
        (
            ".af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))::before",
            ".af-settings *, .af-files *))::before",
            "dashboard",
            &[missing, inventory],
        ),
        (
            ".af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *)) { gap",
            ".af-settings *, .af-files *, .af-users *, .af-quotas *)) { gap",
            "svcmkt",
            &[missing, form, inventory],
        ),
        (
            r#":where(:not(.af-streaming)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-facts"#,
            r#":where(:not(.af-streaming)) .af-v2-facts"#,
            "flowai",
            &[missing, inventory],
        ),
        // The exclusion on an ancestor that is not the `[data-ui="v2"]` compound.
        (
            r#"[data-ui="v2"] .af-menu:where(:not(.af-flowai *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))"#,
            r#"[data-ui="v2"] .af-menu:where(:not(.af-users *, .af-quotas *, .af-audit *)) .af-btn:where(:not(.af-flowai *, .af-settings *, .af-files *))"#,
            "svcmkt",
            &[missing, form, inventory],
        ),
        // After a pseudo-element: the list no longer sits on the subject.
        (
            r#".af-btn:where(:not(.af-services *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))::before"#,
            r#".af-btn::before:where(:not(.af-services *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))"#,
            "dashboard",
            &[form, inventory],
        ),
        // A bare `:not()` adds specificity.
        (
            r#":where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-callout"#,
            r#":where(:not(.af-settings)):where(:not(.af-files)):not(.af-users, .af-quotas, .af-audit) .af-v2-callout"#,
            "dashboard",
            &[missing, form, inventory],
        ),
        // Excluding the admin pages where Settings is not excluded (an Overview-scoped exception).
        (
            r#"[data-ui="v2"]:where(:not(.af-streaming)):where(.af-overview) .af-v2-facts dt"#,
            r#"[data-ui="v2"]:where(:not(.af-streaming)):where(.af-overview):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-facts dt"#,
            "dashboard",
            &[unpaired],
        ),
        // Settings' and Files' arms and ours split over two lists.
        (
            ".af-flowai *, .af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))",
            ".af-flowai *, .af-settings *, .af-files *)):where(:not(.af-users *, .af-quotas *, .af-audit *))",
            "svcmkt",
            &[unpaired, inventory],
        ),
        // D59: ours before Files' instead of after it, in either form.
        (
            r#":where(:not(.af-settings)):where(:not(.af-files)):where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-callout"#,
            r#":where(:not(.af-settings)):where(:not(.af-users, .af-quotas, .af-audit)):where(:not(.af-files)) .af-v2-callout"#,
            "dashboard",
            &[unpaired, inventory],
        ),
        (
            ".af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))::before",
            ".af-settings *, .af-users *, .af-quotas *, .af-audit *, .af-files *))::before",
            "dashboard",
            &[unpaired, inventory],
        ),
        // A FlowAI selector that never reached other pages needs no exclusion.
        (
            r#"[data-ui="v2"] .af-v2-fact {"#,
            r#"[data-ui="v2"]:where(:not(.af-users, .af-quotas, .af-audit)) .af-v2-fact {"#,
            "flowai",
            &[unpaired],
        ),
        // An exclusion outside the pinned blocks.
        (
            r#"[data-ui="v2"]:where(.af-users, .af-quotas, .af-audit) .af-v2-chip"#,
            r#"[data-ui="v2"]:where(.af-users, .af-quotas, .af-audit) .af-v2-chip:where(:not(.af-settings *, .af-files *, .af-users *, .af-quotas *, .af-audit *))"#,
            "after",
            &[stray],
        ),
    ];
    for (from, to, region, tags) in cases {
        let (mut f, mut d, mut s, mut a) = (
            flowai.to_string(),
            dashboard.to_string(),
            svcmkt.to_string(),
            after.to_string(),
        );
        let target = match region {
            "flowai" => &mut f,
            "dashboard" => &mut d,
            "svcmkt" => &mut s,
            _ => &mut a,
        };
        assert_eq!(target.matches(from).count(), 1, "fixture anchor `{from}`");
        *target = target.replace(from, to);
        let caught = check_admin_v2_exclusions(&wrap(&f, &d, &s, &a), &pinned);
        for tag in tags {
            assert!(
                caught.iter().any(|v| v.contains(tag)),
                "{tag} expected for `{to}`: {caught:?}"
            );
        }
        assert!(
            caught
                .iter()
                .all(|v| tags.iter().any(|tag| v.contains(tag))),
            "only {tags:?} expected for `{to}`: {caught:?}"
        );
    }
}

// === Files v2 menus: disabled items, danger items, open trigger (WO-LF LF-A) ===
//
// Files restyles `ActionMenu` with its own skin (the shared v2 menu skin excludes `.af-files *`), so
// the menu-danger and trigger open-state checks judge Files' rules in a pass of their own
// (`MenuSkinScope::Files`), and this check holds Files' disabled menu items to the disabled v2 button.

/// The last value a rule declares for `prop`.
fn css_rule_declared<'a>(rule: &'a CssRule, prop: &str) -> Option<&'a str> {
    rule.declarations
        .iter()
        .rev()
        .find(|(_, name, _)| name == prop)
        .map(|(_, _, value)| value.trim())
}

/// In Files' menus a disabled item, neutral or danger, takes the muted foreground and the opacity of
/// the disabled v2 button (`[data-ui="v2"] .af-v2-btn:disabled`, which Files' ghost buttons inherit)
/// on a transparent row, in both themes: an unconditional disabled rule covers `:disabled` and
/// `[aria-disabled="true"]` and outranks every unguarded Files colour rule on menu items, and every
/// Files hover, focus or active rule on menu items is guarded to enabled items.
fn check_files_v2_menu_disabled_items(css: &str) -> Vec<String> {
    let stripped = strip_css_comments(css);
    let rules = parse_css_rules(&stripped);
    let mut violations = Vec::new();

    // The disabled v2 button the items must look like; fixtures without it fall back to the token.
    let reference = rules.iter().find(|rule| {
        split_top_level_commas(&rule.selector)
            .into_iter()
            .any(|sel| sel.trim() == r#"[data-ui="v2"] .af-v2-btn:disabled"#)
    });
    let want_colour = reference
        .and_then(|rule| css_rule_declared(rule, "color"))
        .unwrap_or("var(--af-control-disabled-fg)");
    let want_opacity = reference.and_then(|rule| css_rule_declared(rule, "opacity"));

    type MenuHit<'a> = ((u32, u32, u32), &'a str, usize);
    let mut disabled: Vec<MenuHit> = Vec::new();
    let mut colours: Vec<MenuHit> = Vec::new();
    let (mut covers_disabled, mut covers_aria) = (false, false);

    for (idx, rule) in rules.iter().enumerate() {
        for sel in split_top_level_commas(&rule.selector)
            .into_iter()
            .map(str::trim)
            .filter(|s| MenuSkinScope::Files.admits(s) && css_selector_targets_menu_item(s))
        {
            let positive = css_split_not_groups(sel).1;
            let interactive =
                css_selector_interaction_state(sel) != "rest" || positive.contains(":active");
            let paints =
                css_rule_background(rule).is_some() || css_rule_declared(rule, "color").is_some();
            if css_selector_is_disabled_state(sel) {
                if interactive || !css_rule_is_unconditional_component(rule) {
                    continue;
                }
                let colour = css_rule_declared(rule, "color");
                let opacity = css_rule_declared(rule, "opacity");
                let background = css_rule_background(rule);
                if colour != Some(want_colour)
                    || opacity.is_none()
                    || (want_opacity.is_some() && opacity != want_opacity)
                    || background.is_some_and(|bg| !css_is_unfilled_background(bg))
                {
                    violations.push(format!(
                        "[files-v2-menu-disabled-look] frontend-rs/styles/input.css:{} `{sel}` gives a disabled menu item color {colour:?}, opacity {opacity:?}, background {background:?}; it must be color `{want_colour}`, opacity {}, on a transparent row (the disabled v2 button)",
                        rule.selector_line,
                        want_opacity.map_or("set".to_string(), |o| format!("`{o}`")),
                    ));
                }
                covers_disabled |= positive.contains(":disabled");
                covers_aria |= positive.contains(r#"[aria-disabled="true"]"#);
                disabled.push((css_selector_specificity(sel), sel, idx));
            } else if interactive {
                if paints && !css_selector_has_enabled_guard(sel) {
                    violations.push(format!(
                        "[files-v2-menu-disabled-hover] frontend-rs/styles/input.css:{} `{sel}` paints a menu item's {} state without `:not(:disabled):not([aria-disabled=\"true\"])`, so a disabled item reacts to the pointer",
                        rule.selector_line,
                        css_selector_interaction_state(sel),
                    ));
                }
            } else if css_rule_declared(rule, "color").is_some()
                && !css_selector_has_enabled_guard(sel)
            {
                colours.push((css_selector_specificity(sel), sel, idx));
            }
        }
    }

    if !(covers_disabled && covers_aria) {
        violations.push(format!(
            "[files-v2-menu-disabled-missing] no unconditional Files `.af-menu > …` rule gives disabled items the disabled look for both `:disabled` and `[aria-disabled=\"true\"]` (:disabled {covers_disabled}, aria-disabled {covers_aria})"
        ));
        return violations;
    }
    for theme in ["dark", "light"] {
        for (c_spec, c_sel, c_idx) in colours
            .iter()
            .filter(|(_, sel, _)| css_selector_applies_in_theme(sel, theme))
        {
            let c_layer = css_rule_layer(&rules[*c_idx]);
            let wins = disabled.iter().any(|(d_spec, d_sel, d_idx)| {
                let d_layer = css_rule_layer(&rules[*d_idx]);
                css_selector_applies_in_theme(d_sel, theme)
                    && (d_layer.is_none() || d_layer == c_layer)
                    && (d_spec > c_spec || (d_spec == c_spec && d_idx > c_idx))
            });
            if !wins {
                violations.push(format!(
                    "[files-v2-menu-disabled-loses] ({theme}) frontend-rs/styles/input.css:{} `{c_sel}` {c_spec:?} colours menu items without an enabled guard and outranks every disabled menu-item rule ({:?})",
                    rules[*c_idx].selector_line,
                    disabled
                        .iter()
                        .map(|(spec, sel, _)| format!("{sel} {spec:?}"))
                        .collect::<Vec<_>>()
                ));
            }
        }
    }
    violations
}

#[test]
fn files_v2_menus_show_disabled_danger_and_open_states() {
    let violations = check_files_v2_menu_disabled_items(&read_input_css());
    assert!(
        violations.is_empty(),
        "Files v2 disabled menu-item violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
    // The two shared menu checks run a Files pass on the real stylesheet too (see their own tests);
    // make sure that pass found Files' rules rather than passing on nothing.
    let css = strip_css_comments(&read_input_css());
    let files_menu_rules = parse_css_rules(&css)
        .into_iter()
        .flat_map(|rule| {
            split_top_level_commas(&rule.selector)
                .into_iter()
                .map(|s| s.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|s| MenuSkinScope::Files.admits(s))
        .filter(|s| s.contains(".af-menu-trigger") || css_selector_targets_menu_item(s))
        .count();
    assert!(
        files_menu_rules >= 6,
        "the Files menu pass should see Files' trigger and item rules, saw {files_menu_rules}"
    );

    // The landed shape (63d90bec): unguarded danger colours, no disabled rule, an unguarded item
    // hover, a dialog danger hover that reaches menu items, and no open trigger rule.
    let landed = r#"
@layer components {
  [data-ui="v2"] .af-v2-btn:disabled,
  [data-ui="v2"] .af-v2-btn[aria-disabled="true"] { background-color: var(--af-v2-surface-2); color: var(--af-control-disabled-fg); opacity: 0.6; }
  [data-ui="v2"].af-files .af-menu-trigger { background-color: transparent; color: var(--af-fg-muted); }
  [data-ui="v2"].af-files .af-transfers-host dialog.af-modal .af-menu-trigger { background-color: transparent; }
  [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-btn-primary, .af-v2-btn, a) { background-color: transparent; color: var(--af-fg-primary); }
  [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"] { color: var(--af-v2-bad-rule); }
  html[data-theme="light"] [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"] { color: var(--af-v2-bad-fg); }
  @media (hover: hover) and (pointer: fine) {
    [data-ui="v2"].af-files dialog.af-modal .af-btn[data-tone="danger"]:not(:disabled):hover { background-color: var(--af-v2-bad-tint-hover); }
    [data-ui="v2"].af-files .af-menu-trigger:hover { background-color: var(--af-v2-surface-2); }
    [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-btn-primary, .af-v2-btn, a):not(:disabled):hover { background-color: var(--af-v2-surface-2); }
  }
}
"#;
    let caught = check_files_v2_menu_disabled_items(landed);
    assert!(
        caught.len() == 2
            && caught[0].contains("[files-v2-menu-disabled-hover]")
            && caught[1].contains("[files-v2-menu-disabled-missing]"),
        "{caught:?}"
    );
    let caught = check_v2_menu_danger_cascade(landed);
    assert!(
        caught
            .iter()
            .filter(|v| v.contains("[v2-menu-danger-unguarded] (Files) "))
            .count()
            == 2
            && caught
                .iter()
                .any(|v| v.contains("[v2-menu-danger-loses] (Files) ")),
        "{caught:?}"
    );
    let caught = check_v2_menu_trigger_open_state(landed);
    assert!(
        caught
            .iter()
            .filter(|v| v.contains("[v2-menu-trigger-open-missing] (Files) "))
            .count()
            == 2,
        "{caught:?}"
    );

    // The fixed shape passes all three Files passes.
    let fixed = r#"
@layer components {
  [data-ui="v2"] .af-v2-btn:disabled,
  [data-ui="v2"] .af-v2-btn[aria-disabled="true"] { background-color: var(--af-v2-surface-2); color: var(--af-control-disabled-fg); opacity: 0.6; }
  [data-ui="v2"] .af-menu-trigger:has(+ .af-menu:popover-open) { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"].af-files .af-menu-trigger { background-color: transparent; color: var(--af-fg-muted); }
  [data-ui="v2"].af-files .af-menu-trigger:is([aria-expanded="true"], :has(+ .af-menu:popover-open)) { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"].af-files .af-transfers-host dialog.af-modal .af-menu-trigger { background-color: transparent; }
  [data-ui="v2"].af-files .af-transfers-host dialog.af-modal .af-menu-trigger:is([aria-expanded="true"], :has(+ .af-menu:popover-open)) { background-color: var(--af-v2-surface-2); }
  [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-btn-primary, .af-v2-btn, a) { background-color: transparent; color: var(--af-fg-primary); }
  [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]) { color: var(--af-v2-bad-rule); }
  html[data-theme="light"] [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"]:not(:disabled):not([aria-disabled="true"]) { color: var(--af-v2-bad-fg); }
  [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-btn-primary, .af-v2-btn, a):is(:disabled, [aria-disabled="true"]) { background-color: transparent; color: var(--af-control-disabled-fg); opacity: 0.6; }
  @media (hover: hover) and (pointer: fine) {
    [data-ui="v2"].af-files dialog.af-modal .af-btn[data-tone="danger"]:not(:disabled):where(:not(.af-menu > *)):hover { background-color: var(--af-v2-bad-tint-hover); }
    [data-ui="v2"].af-files .af-menu-trigger:hover { background-color: var(--af-v2-surface-2); }
    [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-btn-primary, .af-v2-btn, a):not(:disabled):not([aria-disabled="true"]):hover { background-color: var(--af-v2-surface-2); }
  }
}
"#;
    assert_eq!(
        check_files_v2_menu_disabled_items(fixed),
        Vec::<String>::new()
    );
    assert_eq!(check_v2_menu_danger_cascade(fixed), Vec::<String>::new());
    assert_eq!(
        check_v2_menu_trigger_open_state(fixed),
        Vec::<String>::new()
    );

    // Each fix is needed on its own.
    for (from, to, tag) in [
        // A disabled rule that loses to a heavier unguarded light-theme colour.
        (
            r#"html[data-theme="light"] [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"]:not(:disabled):not([aria-disabled="true"])"#,
            r#"html[data-theme="light"] [data-ui="v2"].af-files .af-menu > :is(.af-btn, .af-v2-btn)[data-tone="danger"]:not(:disabled)"#,
            "[files-v2-menu-disabled-loses] (light)",
        ),
        // The wrong look: full opacity, or the rose colour.
        (
            "color: var(--af-control-disabled-fg); opacity: 0.6; }\n  @media",
            "color: var(--af-control-disabled-fg); opacity: 1; }\n  @media",
            "[files-v2-menu-disabled-look]",
        ),
        (
            "background-color: transparent; color: var(--af-control-disabled-fg); opacity: 0.6; }\n  @media",
            "background-color: transparent; color: var(--af-v2-bad-rule); opacity: 0.6; }\n  @media",
            "[files-v2-menu-disabled-look]",
        ),
        // Only `:disabled` covered.
        (
            r#":is(.af-btn, .af-btn-primary, .af-v2-btn, a):is(:disabled, [aria-disabled="true"])"#,
            ":is(.af-btn, .af-btn-primary, .af-v2-btn, a):disabled",
            "[files-v2-menu-disabled-missing]",
        ),
    ] {
        assert_eq!(fixed.matches(from).count(), 1, "{from}");
        let caught = check_files_v2_menu_disabled_items(&fixed.replace(from, to));
        assert!(
            caught.len() == 1 && caught[0].contains(tag),
            "{tag} expected: {caught:?}"
        );
    }
    // The dialog danger hover that reaches menu items again loses to nothing in Files' menus.
    let caught = check_v2_menu_danger_cascade(&fixed.replace(":where(:not(.af-menu > *))", ""));
    assert!(
        caught.len() == 2
            && caught[0].contains("[v2-menu-danger-loses] (Files) (dark, hover)")
            && caught[1].contains("[v2-menu-danger-loses] (Files) (light, hover)"),
        "{caught:?}"
    );
    // The drawer trigger without its own open rule: the page-wide open rule does not outrank it.
    let caught = check_v2_menu_trigger_open_state(&fixed.replace(
        r#"  [data-ui="v2"].af-files .af-transfers-host dialog.af-modal .af-menu-trigger:is([aria-expanded="true"], :has(+ .af-menu:popover-open)) { background-color: var(--af-v2-surface-2); }
"#,
        "",
    ));
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-missing] (Files) "),
        "{caught:?}"
    );
    // An open rule that ties its resting rule loses.
    let caught = check_v2_menu_trigger_open_state(&fixed.replace(
        r#"[data-ui="v2"].af-files .af-menu-trigger:is([aria-expanded="true"], :has(+ .af-menu:popover-open))"#,
        r#"[data-ui="v2"].af-files .af-menu-trigger:where([aria-expanded="true"], :has(+ .af-menu:popover-open))"#,
    ));
    assert!(
        caught.len() == 1 && caught[0].contains("[v2-menu-trigger-open-loses] (Files) "),
        "{caught:?}"
    );
}
