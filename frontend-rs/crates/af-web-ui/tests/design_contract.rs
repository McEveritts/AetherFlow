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

        // Corners are square, the 4px control radius, or a circle. Nothing else.
        let Some((property, value)) = line.split_once(':') else {
            continue;
        };
        let property = property.trim();
        if property.starts_with("--obs-radius-") && property != "--obs-radius-control" {
            violations.push(format!(
                "[single-radius-token] frontend-rs/styles/input.css:{line_no} defines `{property}` — `--obs-radius-control` is the only radius token (see {DESIGN_DOC_REF})"
            ));
        }
        let is_radius = property == "border-radius"
            || (property.starts_with("border-") && property.ends_with("-radius"));
        if !is_radius {
            continue;
        }
        let value = value.trim().trim_end_matches(';').trim();
        let value = value.trim_end_matches("!important").trim();
        let allowed = value.split_whitespace().all(|part| {
            matches!(
                part,
                "0" | "0px" | "50%" | "inherit" | "var(--obs-radius-control)"
            )
        });
        if !allowed {
            violations.push(format!(
                "[three-radii] frontend-rs/styles/input.css:{line_no} sets `{property}: {value}` — corners are `0`, `var(--obs-radius-control)` or `50%` (see {DESIGN_DOC_REF})"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "One-surface CSS contract violations ({}):\n{}",
        violations.len(),
        violations.join("\n")
    );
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
