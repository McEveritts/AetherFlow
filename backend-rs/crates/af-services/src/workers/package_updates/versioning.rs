use super::*;

pub(in crate::workers) static DOTTED_VERSION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s(\[\x22'])(?:v)?((?:\d+:)?\d+\.\d+(?:\.\d+)*(?:(?:a|alpha|b|beta|c|rc|pre|preview)\d+)?(?:\.post\d+)?(?:\.dev\d+)?(?:~[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?)")
        .unwrap()
});
pub(in crate::workers) static DEFAULT_VERSION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s(\[\x22'])(?:v)?((?:\d+:)?[0-9]+(?:\.[0-9]+)*(?:~[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?)")
        .unwrap()
});
pub(in crate::workers) static SYNTHETIC_COMMIT_VERSION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^v?([0-9]+\.[0-9]+(?:\.[0-9]+)?)-(?:([A-Za-z][A-Za-z0-9_-]*)\.)?([0-9a-fA-F]{7,40})$",
    )
    .unwrap()
});

pub fn strip_trailing_version_punctuation(s: &str) -> &str {
    let mut trimmed = s.trim_end_matches(|c: char| {
        c == '.'
            || c == ','
            || c == ';'
            || c == ':'
            || c == ')'
            || c == ']'
            || c == '}'
            || c == '"'
            || c == '\''
    });
    if trimmed.ends_with('+') {
        trimmed = trimmed[..trimmed.len() - 1].trim_end_matches(|c: char| {
            c == '.'
                || c == ','
                || c == ';'
                || c == ':'
                || c == ')'
                || c == ']'
                || c == '}'
                || c == '"'
                || c == '\''
        });
    }
    if trimmed.ends_with('-') {
        let prefix = &trimmed[..trimmed.len() - 1];
        if !prefix.contains('-') && !prefix.contains('+') && !prefix.contains('~') {
            trimmed = prefix.trim_end_matches(|c: char| {
                c == '.'
                    || c == ','
                    || c == ';'
                    || c == ':'
                    || c == ')'
                    || c == ']'
                    || c == '}'
                    || c == '"'
                    || c == '\''
            });
        }
    }
    trimmed
}

pub fn extract_version_from_text(raw: &str) -> String {
    extract_version(raw, "")
}

pub fn extract_version(raw: &str, custom_expr: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return String::new();
    }

    for line in text.lines() {
        let line_trim = line.trim();
        if let Some(map) = parse_component_manifest(line_trim) {
            return normalize_component_manifest(&map);
        }
    }

    let norm_text = af_release::lifecycle::normalize_version(text);

    if !custom_expr.trim().is_empty() {
        if let Ok(re) = Regex::new(custom_expr) {
            if let Some(caps) = re.captures(text) {
                if let Some(m) = caps.get(1) {
                    let s = strip_trailing_version_punctuation(m.as_str().trim());
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
                if let Some(m) = caps.get(0) {
                    let s = strip_trailing_version_punctuation(m.as_str().trim());
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
            if let Some(caps) = re.captures(norm_text) {
                if let Some(m) = caps.get(1) {
                    let s = strip_trailing_version_punctuation(m.as_str().trim());
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
                if let Some(m) = caps.get(0) {
                    let s = strip_trailing_version_punctuation(m.as_str().trim());
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
        }
    }

    if let Some(caps) = SYNTHETIC_COMMIT_VERSION_RE.captures(text) {
        if let Some(m) = caps.get(0) {
            let s = m.as_str().trim();
            let clean = s
                .strip_prefix('v')
                .or_else(|| s.strip_prefix('V'))
                .unwrap_or(s);
            return clean.to_string();
        }
    }
    if let Some(caps) = SYNTHETIC_COMMIT_VERSION_RE.captures(norm_text) {
        if let Some(m) = caps.get(0) {
            let s = m.as_str().trim();
            let clean = s
                .strip_prefix('v')
                .or_else(|| s.strip_prefix('V'))
                .unwrap_or(s);
            return clean.to_string();
        }
    }

    let clean_text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    if is_git_commit_sha(clean_text) {
        return clean_text.to_string();
    }

    let clean_norm = norm_text
        .strip_prefix('v')
        .or_else(|| norm_text.strip_prefix('V'))
        .unwrap_or(norm_text);
    if is_git_commit_sha(clean_norm) {
        return clean_norm.to_string();
    }

    if let Some(caps) = DOTTED_VERSION_RE.captures(text) {
        if let Some(m) = caps.get(1) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    if let Some(caps) = DOTTED_VERSION_RE.captures(norm_text) {
        if let Some(m) = caps.get(1) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }

    for token in text.split_whitespace().chain(norm_text.split_whitespace()) {
        let trimmed_token = token.trim_matches(|c: char| {
            c == '(' || c == ')' || c == '[' || c == ']' || c == '"' || c == '\'' || c == ','
        });
        let clean = trimmed_token
            .strip_prefix('v')
            .or_else(|| trimmed_token.strip_prefix('V'))
            .unwrap_or(trimmed_token);
        if is_git_commit_sha(clean) {
            return clean.to_string();
        }
    }

    if let Some(caps) = DEFAULT_VERSION_RE.captures(text) {
        if let Some(m) = caps.get(1) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
        if let Some(m) = caps.get(0) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    if let Some(caps) = DEFAULT_VERSION_RE.captures(norm_text) {
        if let Some(m) = caps.get(1) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
        if let Some(m) = caps.get(0) {
            let s = strip_trailing_version_punctuation(m.as_str().trim());
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }

    String::new()
}

pub(in crate::workers) fn parse_git_head(output: &str) -> anyhow::Result<String> {
    let head = output.split_whitespace().next().unwrap_or_default();
    if !is_git_commit(head) {
        anyhow::bail!("invalid Git HEAD commit");
    }
    Ok(head.to_string())
}

pub(in crate::workers) fn is_git_commit(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(in crate::workers) fn dpkg_char_order(c: Option<u8>) -> i32 {
    match c {
        Some(b'~') => -1,
        None => 0,
        Some(b) if b.is_ascii_alphabetic() => b as i32,
        Some(b) => (b as i32) + 256,
    }
}

pub fn dpkg_verrevcmp(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut i = 0;
    let mut j = 0;

    while i < ab.len() || j < bb.len() {
        while (i < ab.len() && !ab[i].is_ascii_digit()) || (j < bb.len() && !bb[j].is_ascii_digit())
        {
            let ac = if i < ab.len() && !ab[i].is_ascii_digit() {
                Some(ab[i])
            } else {
                None
            };
            let bc = if j < bb.len() && !bb[j].is_ascii_digit() {
                Some(bb[j])
            } else {
                None
            };
            let ord = dpkg_char_order(ac).cmp(&dpkg_char_order(bc));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            if ac.is_some() {
                i += 1;
            }
            if bc.is_some() {
                j += 1;
            }
        }

        while i < ab.len() && ab[i] == b'0' {
            i += 1;
        }
        while j < bb.len() && bb[j] == b'0' {
            j += 1;
        }

        let i_start = i;
        while i < ab.len() && ab[i].is_ascii_digit() {
            i += 1;
        }
        let j_start = j;
        while j < bb.len() && bb[j].is_ascii_digit() {
            j += 1;
        }

        let a_len = i - i_start;
        let b_len = j - j_start;
        if a_len != b_len {
            return a_len.cmp(&b_len);
        }

        let ord = ab[i_start..i].cmp(&bb[j_start..j]);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }

    std::cmp::Ordering::Equal
}

pub(in crate::workers) fn parse_debian_version(raw: &str) -> (u64, &str, &str) {
    let mut s = raw.trim();
    if !s.starts_with(|c: char| c.is_ascii_digit()) {
        s = normalize_tag_or_version_prefix(s);
    }
    let (epoch, remainder) = if let Some((ep, rem)) = s.split_once(':') {
        if !ep.is_empty() && ep.bytes().all(|b| b.is_ascii_digit()) {
            (ep.parse::<u64>().unwrap_or(0), rem)
        } else {
            (0, s)
        }
    } else {
        (0, s)
    };
    let (upstream, debian_revision) = if let Some((up, rev)) = remainder.rsplit_once('-') {
        (up, rev)
    } else {
        (remainder, "")
    };
    (epoch, upstream, debian_revision)
}

pub fn compare_debian_versions_str(a: &str, b: &str) -> std::cmp::Ordering {
    let (a_epoch, a_up, a_rev) = parse_debian_version(a);
    let (b_epoch, b_up, b_rev) = parse_debian_version(b);

    if a_epoch != b_epoch {
        return a_epoch.cmp(&b_epoch);
    }

    let up_ord = dpkg_verrevcmp(a_up, b_up);
    if up_ord != std::cmp::Ordering::Equal {
        return up_ord;
    }

    dpkg_verrevcmp(a_rev, b_rev)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pep440PreKind {
    Alpha,
    Beta,
    Rc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pep440Version {
    epoch: u64,
    segments: Vec<u64>,
    pre: Option<(Pep440PreKind, u64)>,
    post: Option<u64>,
    dev: Option<u64>,
}

impl Pep440Version {
    fn has_suffix(&self) -> bool {
        self.pre.is_some() || self.post.is_some() || self.dev.is_some()
    }

    fn cmp_pep440(&self, other: &Self) -> std::cmp::Ordering {
        let ord = self.epoch.cmp(&other.epoch);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
        let max_len = self.segments.len().max(other.segments.len());
        for i in 0..max_len {
            let a = self.segments.get(i).copied().unwrap_or(0);
            let b = other.segments.get(i).copied().unwrap_or(0);
            let ord = a.cmp(&b);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        self.stage_key().cmp(&other.stage_key())
    }

    fn stage_key(&self) -> (u8, u8, u64, u8, u64, u8, u64) {
        match (self.pre, self.post, self.dev) {
            (None, None, Some(dev)) => (0, 0, 0, 0, 0, 0, dev),
            (Some((kind, pre_n)), None, Some(dev)) => (1, kind as u8, pre_n, 0, 0, 0, dev),
            (Some((kind, pre_n)), None, None) => (1, kind as u8, pre_n, 1, 0, 0, 0),
            (Some((kind, pre_n)), Some(post), Some(dev)) => (1, kind as u8, pre_n, 2, post, 0, dev),
            (Some((kind, pre_n)), Some(post), None) => (1, kind as u8, pre_n, 2, post, 1, 0),
            (None, None, None) => (2, 0, 0, 0, 0, 0, 0),
            (None, Some(post), Some(dev)) => (3, 0, 0, 0, post, 0, dev),
            (None, Some(post), None) => (3, 0, 0, 0, post, 1, 0),
        }
    }

    fn to_semver(&self) -> SemverVersion {
        let mut ids = Vec::new();
        if let Some((kind, num)) = self.pre {
            let tag = match kind {
                Pep440PreKind::Alpha => "a",
                Pep440PreKind::Beta => "b",
                Pep440PreKind::Rc => "rc",
            };
            ids.push(PrereleaseIdentifier::Alpha(tag.to_string()));
            ids.push(PrereleaseIdentifier::Numeric(num.to_string()));
        }
        if let Some(dev) = self.dev {
            if self.pre.is_none() && self.post.is_none() {
                ids.push(PrereleaseIdentifier::Alpha("dev".to_string()));
                ids.push(PrereleaseIdentifier::Numeric(dev.to_string()));
            }
        }
        SemverVersion {
            epoch: self.epoch,
            segments: self.segments.clone(),
            prerelease: if ids.is_empty() { None } else { Some(ids) },
        }
    }
}

fn take_ascii_u64(s: &str) -> Option<(u64, &str)> {
    let digits_end = s
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    if digits_end == 0 {
        return None;
    }
    let val = s[..digits_end].parse::<u64>().ok()?;
    Some((val, &s[digits_end..]))
}

fn parse_pep440(raw: &str) -> Option<Pep440Version> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let s_no_build = match s.split_once('+') {
        Some((v, _)) => v.trim(),
        None => s,
    };
    let norm = af_release::lifecycle::normalize_version(s_no_build);
    if norm.is_empty() || norm.contains(['~', '-', '_', ' ']) {
        return None;
    }

    let (epoch, rest) = if let Some((ep, rem)) = norm.split_once([':', '!']) {
        if !ep.is_empty() && ep.bytes().all(|b| b.is_ascii_digit()) {
            (ep.parse::<u64>().ok()?, rem)
        } else {
            return None;
        }
    } else {
        (0, norm)
    };

    let mut segments = Vec::new();
    let mut cur = rest;
    loop {
        let (seg, after_digits) = take_ascii_u64(cur)?;
        segments.push(seg);
        if let Some(after_dot) = after_digits.strip_prefix('.') {
            if after_dot.starts_with(|c: char| c.is_ascii_digit()) {
                cur = after_dot;
                continue;
            }
            cur = after_digits;
            break;
        }
        cur = after_digits;
        break;
    }

    if segments.len() < 2 {
        return None;
    }

    let lower = cur.to_ascii_lowercase();
    let mut rem = lower.as_str();
    let mut pre = None;
    let mut post = None;
    let mut dev = None;

    if !rem.is_empty() {
        let candidate = rem.strip_prefix('.').unwrap_or(rem);
        let matched_pre = [
            ("alpha", Pep440PreKind::Alpha),
            ("beta", Pep440PreKind::Beta),
            ("preview", Pep440PreKind::Rc),
            ("pre", Pep440PreKind::Rc),
            ("rc", Pep440PreKind::Rc),
            ("a", Pep440PreKind::Alpha),
            ("b", Pep440PreKind::Beta),
            ("c", Pep440PreKind::Rc),
        ]
        .into_iter()
        .find_map(|(prefix, kind)| candidate.strip_prefix(prefix).map(|r| (kind, r)));

        if let Some((kind, after_label)) = matched_pre {
            let after_sep = after_label.strip_prefix('.').unwrap_or(after_label);
            let (num, after_num) = take_ascii_u64(after_sep)?;
            pre = Some((kind, num));
            rem = after_num;
        }
    }

    if !rem.is_empty() {
        let candidate = rem.strip_prefix('.').unwrap_or(rem);
        if let Some(after_post) = candidate.strip_prefix("post") {
            let after_sep = after_post.strip_prefix('.').unwrap_or(after_post);
            let (num, after_num) = take_ascii_u64(after_sep)?;
            post = Some(num);
            rem = after_num;
        }
    }

    if !rem.is_empty() {
        let candidate = rem.strip_prefix('.').unwrap_or(rem);
        if let Some(after_dev) = candidate.strip_prefix("dev") {
            let after_sep = after_dev.strip_prefix('.').unwrap_or(after_dev);
            let (num, after_num) = take_ascii_u64(after_sep)?;
            dev = Some(num);
            rem = after_num;
        }
    }

    if !rem.is_empty() {
        return None;
    }

    Some(Pep440Version {
        epoch,
        segments,
        pre,
        post,
        dev,
    })
}

/// Parses synthetic commit versions: `<semver>-<sha>`, `<semver>-<pre>.<sha>`,
/// and `0.0.0-master.<hex>`. Rejects pure numeric build numbers and dates
/// (e.g. `13.4.0-49939552719`, `1.39.0-nightly.20261217`).
pub(in crate::workers) fn parse_synthetic_commit_pair(token: &str) -> Option<(&str, &str)> {
    let trimmed = token.trim();
    let s = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(trimmed);
    let (base, suffix) = s.split_once('-')?;
    if base.is_empty()
        || !base
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }

    // Form 1: <semver>-<sha> (e.g. 1.5.3-427f1df..., 1.37.5-d181d2a2)
    if !suffix.contains('.') && is_git_commit_sha(suffix) {
        return Some((base, suffix));
    }

    // Form 2: <semver>-<pre>.<sha> (e.g. 0.0.0-master.a4c37f4, 0.0.0-master.1234567)
    if let Some((label, sha)) = suffix.rsplit_once('.') {
        if !label.is_empty()
            && !label.starts_with('.')
            && !label.ends_with('.')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            let is_commit = is_git_commit_sha(sha)
                || (label.eq_ignore_ascii_case("master")
                    && af_release::lifecycle::is_hex_digits_7_to_40(sha)
                    && !(sha.len() == 8 && sha.bytes().all(|b| b.is_ascii_digit())));
            if is_commit {
                let prefix_with_label = &s[..s.len() - sha.len() - 1];
                return Some((prefix_with_label, sha));
            }
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workers) struct SemverVersion {
    epoch: u64,
    segments: Vec<u64>,
    prerelease: Option<Vec<PrereleaseIdentifier>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workers) enum PrereleaseIdentifier {
    Numeric(String),
    Alpha(String),
}

pub(in crate::workers) fn parse_semver(raw: &str) -> Option<SemverVersion> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // In SemVer mode, strip build metadata (+...)
    let s_no_build = match s.split_once('+') {
        Some((v, _)) => v.trim(),
        None => s,
    };
    let norm = af_release::lifecycle::normalize_version(s_no_build);
    if norm.is_empty() {
        return None;
    }

    let (epoch, rest) = if let Some((ep, rem)) = norm.split_once(':') {
        if !ep.is_empty() && ep.bytes().all(|b| b.is_ascii_digit()) {
            (ep.parse::<u64>().ok()?, rem)
        } else {
            (0, norm)
        }
    } else {
        (0, norm)
    };

    if rest.is_empty() || !rest.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }

    let (normal_str, prerelease_opt) = match rest.find(['-', '~']) {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };

    let mut segments = Vec::new();
    let mut all_numeric = true;
    for seg in normal_str.split('.') {
        let seg_trim = seg.trim();
        if seg_trim.is_empty() || !seg_trim.bytes().all(|b| b.is_ascii_digit()) {
            all_numeric = false;
            break;
        }
        segments.push(seg_trim.parse::<u64>().ok()?);
    }
    if !all_numeric || segments.is_empty() {
        return parse_pep440(raw).map(|v| v.to_semver());
    }

    let prerelease = match prerelease_opt {
        Some(pre) if !pre.trim().is_empty() => {
            let mut ids = Vec::new();
            for part in pre.trim().split('.') {
                let part_trim = part.trim();
                if part_trim.is_empty() {
                    continue;
                }
                if part_trim.bytes().all(|b| b.is_ascii_digit()) {
                    let canonical = part_trim.trim_start_matches('0');
                    let canonical = if canonical.is_empty() { "0" } else { canonical };
                    ids.push(PrereleaseIdentifier::Numeric(canonical.to_string()));
                } else {
                    ids.push(PrereleaseIdentifier::Alpha(part_trim.to_string()));
                }
            }
            if ids.is_empty() {
                None
            } else {
                Some(ids)
            }
        }
        _ => None,
    };

    Some(SemverVersion {
        epoch,
        segments,
        prerelease,
    })
}

fn next_natural_chunk(s: &str) -> Option<(bool, &str, &str)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let is_digit = bytes[0].is_ascii_digit();
    let end = bytes
        .iter()
        .position(|b| b.is_ascii_digit() != is_digit)
        .unwrap_or(bytes.len());
    Some((is_digit, &s[..end], &s[end..]))
}

fn compare_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Natural chunk comparison for alphanumeric SemVer prerelease identifiers,
/// matching bash `_af_natural_chunks` (`packages/lib/versions_apt.sh`).
fn compare_natural_alpha_identifiers(a: &str, b: &str) -> std::cmp::Ordering {
    let mut rem_a = a;
    let mut rem_b = b;
    loop {
        match (next_natural_chunk(rem_a), next_natural_chunk(rem_b)) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some((is_dig_a, chunk_a, tail_a)), Some((is_dig_b, chunk_b, tail_b))) => {
                let ord = match (is_dig_a, is_dig_b) {
                    (true, true) => {
                        let ca = chunk_a.trim_start_matches('0');
                        let cb = chunk_b.trim_start_matches('0');
                        let ca = if ca.is_empty() { "0" } else { ca };
                        let cb = if cb.is_empty() { "0" } else { cb };
                        ca.len().cmp(&cb.len()).then_with(|| ca.cmp(cb))
                    }
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    (false, false) => compare_ascii_case_insensitive(chunk_a, chunk_b),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                rem_a = tail_a;
                rem_b = tail_b;
            }
        }
    }
}

pub(in crate::workers) fn compare_semver_versions(a: &str, b: &str) -> std::cmp::Ordering {
    if let (Some(pa), Some(pb)) = (parse_pep440(a), parse_pep440(b)) {
        if pa.has_suffix() || pb.has_suffix() {
            return pa.cmp_pep440(&pb);
        }
    }
    let (Some(sa), Some(sb)) = (parse_semver(a), parse_semver(b)) else {
        let a_norm = af_release::lifecycle::normalize_version(a);
        let b_norm = af_release::lifecycle::normalize_version(b);
        return dpkg_verrevcmp(a_norm, b_norm);
    };

    if sa.epoch != sb.epoch {
        return sa.epoch.cmp(&sb.epoch);
    }

    let max_len = sa.segments.len().max(sb.segments.len());
    for i in 0..max_len {
        let seg_a = sa.segments.get(i).copied().unwrap_or(0);
        let seg_b = sb.segments.get(i).copied().unwrap_or(0);
        let ord = seg_a.cmp(&seg_b);
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }

    match (&sa.prerelease, &sb.prerelease) {
        (None, None) => std::cmp::Ordering::Equal,
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(ids_a), Some(ids_b)) => {
            for (id_a, id_b) in ids_a.iter().zip(ids_b.iter()) {
                let ord = match (id_a, id_b) {
                    (PrereleaseIdentifier::Numeric(na), PrereleaseIdentifier::Numeric(nb)) => {
                        na.len().cmp(&nb.len()).then_with(|| na.cmp(nb))
                    }
                    (PrereleaseIdentifier::Numeric(_), PrereleaseIdentifier::Alpha(_)) => {
                        std::cmp::Ordering::Less
                    }
                    (PrereleaseIdentifier::Alpha(_), PrereleaseIdentifier::Numeric(_)) => {
                        std::cmp::Ordering::Greater
                    }
                    (PrereleaseIdentifier::Alpha(sa), PrereleaseIdentifier::Alpha(sb)) => {
                        compare_natural_alpha_identifiers(sa, sb)
                    }
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            ids_a.len().cmp(&ids_b.len())
        }
    }
}

pub fn is_newer_version(local: &str, remote: &str) -> bool {
    is_remote_version_newer(local, remote)
}

pub fn versions_match_target_internal(expected: &str, achieved: &str) -> bool {
    af_release::lifecycle::versions_match_target(achieved, expected)
}

/// Compares two version strings using Debian Policy (§5.6.12 `dpkg --compare-versions`),
/// SemVer prerelease ordering, git commit SHAs, synthetic commit versions, and component manifests.
pub fn is_remote_version_newer(local: &str, remote: &str) -> bool {
    is_remote_version_newer_for_source(local, remote, "")
}

pub fn is_remote_version_newer_for_source(local: &str, remote: &str, update_source: &str) -> bool {
    let l_trim = local.trim();
    let r_trim = remote.trim();

    // 1. Multi-component manifests (frontend:...,backend:...,proxy:...)
    let l_manifest = parse_component_manifest(l_trim);
    let r_manifest = parse_component_manifest(r_trim);

    if l_manifest.is_some() || r_manifest.is_some() {
        if let (Some(installed_map), Some(latest_map)) = (l_manifest.as_ref(), r_manifest.as_ref())
        {
            if latest_map.len() != installed_map.len() {
                return true;
            }
            for (comp, latest_val) in latest_map {
                let Some(inst_val) = installed_map.get(comp) else {
                    return true;
                };
                let is_hex_pair = (af_release::lifecycle::is_hex_digits_7_to_40(latest_val)
                    || af_release::lifecycle::is_hex_digits_7_to_40(
                        af_release::lifecycle::normalize_version(latest_val),
                    ))
                    && (af_release::lifecycle::is_hex_digits_7_to_40(inst_val)
                        || af_release::lifecycle::is_hex_digits_7_to_40(
                            af_release::lifecycle::normalize_version(inst_val),
                        ));
                if is_hex_pair {
                    if !af_release::lifecycle::commits_match_prefix(latest_val, inst_val, true) {
                        return true;
                    }
                } else {
                    if af_release::lifecycle::commits_match_prefix(latest_val, inst_val, false) {
                        continue;
                    }
                    if af_release::lifecycle::single_version_matches(inst_val, latest_val) {
                        continue;
                    }
                    if is_newer_version_scalar_for_source(inst_val, latest_val, update_source) {
                        return true;
                    }
                }
            }
            return false;
        } else if let Some(l_map) = l_manifest.as_ref() {
            let r_clean = af_release::lifecycle::normalize_version(r_trim);
            if is_git_commit_sha(r_clean) {
                if let Some(l_frontend) = l_map.get("frontend") {
                    return !af_release::lifecycle::commits_match_prefix(l_frontend, r_clean, true);
                }
            }
            return true;
        } else if let Some(r_map) = r_manifest.as_ref() {
            let l_clean = af_release::lifecycle::normalize_version(l_trim);
            if is_git_commit_sha(l_clean) {
                if let Some(r_frontend) = r_map.get("frontend") {
                    return !af_release::lifecycle::commits_match_prefix(l_clean, r_frontend, true);
                }
            }
            return true;
        }
    }

    is_newer_version_scalar_for_source(l_trim, r_trim, update_source)
}

pub fn is_version_newer_for_source(local: &str, remote: &str, update_source: &str) -> bool {
    is_remote_version_newer_for_source(local, remote, update_source)
}

pub fn is_newer_version_scalar(local: &str, remote: &str) -> bool {
    is_newer_version_scalar_for_source(local, remote, "")
}

pub fn is_newer_version_scalar_for_source(local: &str, remote: &str, update_source: &str) -> bool {
    let l_trim = local.trim();
    let r_trim = remote.trim();

    if r_trim.is_empty() || update_source.trim().eq_ignore_ascii_case("vendor") {
        return false;
    }

    if matches!(
        update_source.trim().to_ascii_lowercase().as_str(),
        "apt" | "apt_remote"
    ) {
        return compare_debian_versions_str(l_trim, r_trim) == std::cmp::Ordering::Less;
    }

    let l_norm = af_release::lifecycle::normalize_version(local);
    let r_norm = af_release::lifecycle::normalize_version(remote);

    if l_norm == r_norm
        || (is_git_commit_sha(l_norm)
            && is_git_commit_sha(r_norm)
            && l_norm.eq_ignore_ascii_case(r_norm))
    {
        return false;
    }

    let src_lower = update_source.trim().to_ascii_lowercase();
    let is_commit_source = matches!(
        src_lower.as_str(),
        "git" | "git_commit" | "git_head" | "gitea_nightly"
    );
    let is_synthetic_commit_source =
        is_commit_source || matches!(src_lower.as_str(), "oci" | "npm" | "kasmvnc_preview");

    // Gitea dev build string (e.g. 29.0.0+dev-644-g16dd9ee2a2) vs 40-hex commit SHA
    if is_commit_source
        && af_release::lifecycle::package_version_matches_target("gitea", l_trim, r_trim)
    {
        return false;
    }

    // 2. Synthetic commit versions (0.1.0-<sha>, 1.5.3-<sha40>, 0.0.0-master.<sha>)
    let l_synth = parse_synthetic_commit_pair(l_trim);
    let r_synth = parse_synthetic_commit_pair(r_trim);

    if let Some((l_base, l_sha)) = l_synth {
        if let Some((r_base, r_sha)) = r_synth {
            if is_synthetic_commit_source {
                match compare_semver_versions(l_base, r_base) {
                    std::cmp::Ordering::Less => return true,
                    std::cmp::Ordering::Greater => return false,
                    std::cmp::Ordering::Equal => {
                        return !af_release::lifecycle::commits_match_prefix(l_sha, r_sha, true);
                    }
                }
            }
        } else {
            let r_clean = af_release::lifecycle::normalize_version(r_trim);
            if !r_clean.contains('.') && is_git_commit_sha(r_clean) {
                return !af_release::lifecycle::commits_match_prefix(l_sha, r_clean, true);
            }
        }
    } else if let Some((_r_base, r_sha)) = r_synth {
        let l_clean = af_release::lifecycle::normalize_version(l_trim);
        if !l_clean.contains('.') && is_git_commit_sha(l_clean) {
            return !af_release::lifecycle::commits_match_prefix(l_clean, r_sha, true);
        }
    }

    // 3. Short & full git commit SHAs
    let l_clean = af_release::lifecycle::normalize_version(l_trim);
    let r_clean = af_release::lifecycle::normalize_version(r_trim);
    let l_is_hex_sha =
        af_release::lifecycle::is_hex_digits_7_to_40(l_clean) && !l_clean.contains('.');
    let r_is_hex_sha =
        af_release::lifecycle::is_hex_digits_7_to_40(r_clean) && !r_clean.contains('.');
    let l_is_sha = is_git_commit_sha(l_clean) && !l_clean.bytes().all(|b| b.is_ascii_digit());
    let r_is_sha = is_git_commit_sha(r_clean) && !r_clean.bytes().all(|b| b.is_ascii_digit());
    let l_is_commit_sha = is_git_commit_sha(l_clean) && !l_clean.contains('.');
    let r_is_commit_sha = is_git_commit_sha(r_clean) && !r_clean.contains('.');

    let both_all_digits =
        l_clean.bytes().all(|b| b.is_ascii_digit()) && r_clean.bytes().all(|b| b.is_ascii_digit());
    let unequal_digit_tags = both_all_digits
        && l_clean.len() != r_clean.len()
        && l_clean.len() != 40
        && r_clean.len() != 40;

    if l_is_hex_sha
        && r_is_hex_sha
        && !unequal_digit_tags
        && (is_commit_source || l_is_sha || r_is_sha)
    {
        return !af_release::lifecycle::commits_match_prefix(l_clean, r_clean, true);
    }

    // Never fall through to dpkg_verrevcmp when one side is a commit SHA and the other is SemVer/PEP 440.
    if l_is_commit_sha && !r_is_commit_sha {
        return parse_semver(r_trim).is_some() || parse_pep440(r_trim).is_some();
    }
    if !l_is_commit_sha && r_is_commit_sha {
        return is_commit_source;
    }

    compare_semver_versions(l_trim, r_trim) == std::cmp::Ordering::Less
}

pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    compare_versions_for_source(a, b, "")
}

pub fn compare_versions_for_source(a: &str, b: &str, update_source: &str) -> std::cmp::Ordering {
    if matches!(
        update_source.trim().to_ascii_lowercase().as_str(),
        "apt" | "apt_remote"
    ) {
        return compare_debian_versions_str(a, b);
    }

    let a_norm = af_release::lifecycle::normalize_version(a);
    let b_norm = af_release::lifecycle::normalize_version(b);
    if a_norm == b_norm
        || (is_git_commit_sha(a_norm)
            && is_git_commit_sha(b_norm)
            && a_norm.eq_ignore_ascii_case(b_norm))
    {
        return std::cmp::Ordering::Equal;
    }

    if af_release::lifecycle::commits_match_prefix(a_norm, b_norm, false) {
        return std::cmp::Ordering::Equal;
    }
    if is_git_commit_sha(a_norm)
        && is_git_commit_sha(b_norm)
        && !(a_norm.bytes().all(|b| b.is_ascii_digit())
            && b_norm.bytes().all(|b| b.is_ascii_digit()))
    {
        return a_norm
            .to_ascii_lowercase()
            .cmp(&b_norm.to_ascii_lowercase());
    }

    compare_semver_versions(a, b)
}

#[cfg(test)]
mod channel_versioning_tests {
    use super::*;

    #[test]
    fn semver_vs_sha_never_falls_through_to_dpkg_ordering() {
        // Leading-zero or lower-digit SHAs compared against SemVer must never
        // depend on dpkg string/numeric ordering.
        let low_sha = "0abc27c70b94841143443fa97562c27c0376e32b";
        let mid_sha = "2c9927c70b94841143443fa97562c27c0376e32b";
        let high_sha = "f7c27c70b94841143443fa97562c27c0376e32b1";

        // On commit sources (git / gitea_nightly): SemVer -> any SHA is newer
        for sha in [low_sha, mid_sha, high_sha] {
            assert!(is_newer_version_scalar_for_source("0.34.1", sha, "git"));
            assert!(is_newer_version_scalar_for_source("3.34.0", sha, "git"));
            assert!(is_newer_version_scalar_for_source(
                "29.0.0",
                sha,
                "gitea_nightly"
            ));
            // On non-commit source (e.g. github): SemVer -> SHA is NOT offered via dpkg
            assert!(!is_newer_version_scalar_for_source("0.34.1", sha, "github"));
            assert!(!is_newer_version_scalar_for_source("3.34.0", sha, "github"));
            // SHA -> SemVer/PEP 440 is always considered newer (never depends on leading digit!)
            assert!(is_newer_version_scalar_for_source(sha, "0.34.1", "github"));
            assert!(is_newer_version_scalar_for_source(sha, "3.34.0", "github"));
            assert!(is_newer_version_scalar_for_source(
                sha,
                "0.5.0b3.dev102",
                "pypi"
            ));
        }
    }

    #[test]
    fn synthetic_commit_handles_flood_master_vaultwarden_and_kasmvnc_without_false_positives() {
        assert_eq!(
            parse_synthetic_commit_pair("0.0.0-master.a4c37f4"),
            Some(("0.0.0-master", "a4c37f4"))
        );
        assert_eq!(
            parse_synthetic_commit_pair("1.37.5-d181d2a2"),
            Some(("1.37.5", "d181d2a2"))
        );
        assert_eq!(
            parse_synthetic_commit_pair("1.5.3-427f1df01244e072da1e606c1497a2596e9e5081"),
            Some(("1.5.3", "427f1df01244e072da1e606c1497a2596e9e5081"))
        );
        // Numeric build numbers / date stamps are NOT synthetic commits
        assert_eq!(parse_synthetic_commit_pair("13.4.0-49939552719"), None);
        assert_eq!(parse_synthetic_commit_pair("1.39.0-nightly.20261217"), None);
        assert_eq!(parse_synthetic_commit_pair("27.0.0-testing-20261216"), None);

        // Ordering on npm / oci / kasmvnc_preview / git
        assert!(is_newer_version_scalar_for_source(
            "0.0.0-master.a4c37f4",
            "0.0.0-master.b5d48e5",
            "npm"
        ));
        assert!(!is_newer_version_scalar_for_source(
            "0.0.0-master.a4c37f4",
            "0.0.0-master.a4c37f4",
            "npm"
        ));
        assert!(is_newer_version_scalar_for_source(
            "1.37.5-d181d2a2",
            "1.37.6-0000000a",
            "oci"
        ));
        assert!(!is_newer_version_scalar_for_source(
            "1.37.6-0000000a",
            "1.37.5-d181d2a2",
            "oci"
        ));
        assert!(!is_newer_version_scalar_for_source(
            "1.5.3-427f1df0",
            "1.5.3-427f1df01244e072da1e606c1497a2596e9e5081",
            "kasmvnc_preview"
        ));
        assert!(is_newer_version_scalar_for_source(
            "1.5.3-427f1df01244e072da1e606c1497a2596e9e5081",
            "1.5.3-999999901244e072da1e606c1497a2596e9e5081",
            "kasmvnc_preview"
        ));
    }

    #[test]
    fn pep440_and_gitea_dev_version_comparison_in_af_services() {
        assert!(is_newer_version_scalar_for_source(
            "2026.12.0b7",
            "2026.12.0",
            "github"
        ));
        assert!(!is_newer_version_scalar_for_source(
            "2026.12.0",
            "2026.12.0b7",
            "github"
        ));
        assert!(is_newer_version_scalar_for_source(
            "5.2.0Beta2",
            "5.2.0RC4",
            "github"
        ));
        assert!(is_newer_version_scalar_for_source(
            "5.2.0RC4", "5.2.0", "github"
        ));
        assert!(is_newer_version_scalar_for_source(
            "35.0.4rc3",
            "35.0.4",
            "github"
        ));
        assert!(is_newer_version_scalar_for_source(
            "0.5.0.dev1",
            "0.5.0a1",
            "pypi"
        ));
        assert!(is_newer_version_scalar_for_source(
            "0.5.0b3.dev102",
            "0.5.0b3",
            "pypi"
        ));

        // Gitea dev build string equals its 40-hex commit SHA (no update loop)
        let sha = "16dd9ee2a243503cec801788c0b041fddb0161d2";
        assert!(!is_newer_version_scalar_for_source(
            "29.0.0+dev-644-g16dd9ee2a2",
            sha,
            "gitea_nightly"
        ));
        assert!(is_newer_version_scalar_for_source(
            "29.0.0+dev-644-g16dd9ee2a2",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "gitea_nightly"
        ));
    }

    #[test]
    fn semver_natural_alphanumeric_prerelease_ordering_matches_bash() {
        use std::cmp::Ordering;

        // paperless-ngx style beta.rcN progression (rc10 > rc9 > rc2 > rc1)
        let rc_chain = [
            "2.16.0-beta.rc1",
            "2.16.0-beta.rc2",
            "2.16.0-beta.rc9",
            "2.16.0-beta.rc10",
            "2.16.0",
        ];
        for pair in rc_chain.windows(2) {
            let (older, newer) = (pair[0], pair[1]);
            assert_eq!(
                compare_semver_versions(older, newer),
                Ordering::Less,
                "expected {older} < {newer}"
            );
            assert_eq!(
                compare_semver_versions(newer, older),
                Ordering::Greater,
                "expected {newer} > {older}"
            );
            assert!(
                is_remote_version_newer(older, newer),
                "expected {newer} newer than {older}"
            );
            assert!(
                !is_remote_version_newer(newer, older),
                "expected {older} NOT newer than {newer}"
            );
        }

        // Standard SemVer prerelease progression and pure-numeric ordering
        for (older, newer) in [
            ("1.0.0-alpha", "1.0.0-beta"),
            ("1.0.0-beta", "1.0.0-rc.1"),
            ("1.0.0-rc.1", "1.0.0"),
            ("1.0.0-beta.2", "1.0.0-beta.11"),
            ("1.0.0-1", "1.0.0-1a"),
            ("1.0.0-99", "1.0.0-alpha"),
            ("1.0.0-1a", "1.0.0-a1"),
            ("1.0.0-rc", "1.0.0-rc1"),
            ("1.0.0-rc1", "1.0.0-rc1a"),
            ("1.0.0-rc2", "1.0.0-RC10"),
        ] {
            assert_eq!(
                compare_semver_versions(older, newer),
                Ordering::Less,
                "expected {older} < {newer}"
            );
            assert_eq!(
                compare_semver_versions(newer, older),
                Ordering::Greater,
                "expected {newer} > {older}"
            );
        }

        // Leading zeros and ASCII case in natural chunks match _af_natural_chunks
        assert_eq!(
            compare_semver_versions("2.16.0-beta.rc02", "2.16.0-beta.rc2"),
            Ordering::Equal
        );
        assert_eq!(
            compare_semver_versions("2.16.0-beta.RC2", "2.16.0-beta.rc2"),
            Ordering::Equal
        );
    }
}
