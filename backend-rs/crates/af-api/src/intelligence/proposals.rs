use crate::routes::services::{validate_service_control_target, ServiceControlReq};
use af_models::api_assistant::ProposedAction;
use serde::Deserialize;
use std::fmt;

pub(crate) const MAX_PROPOSAL_RATIONALE_CHARS: usize = 280;
const MAX_PROPOSAL_JSON_BYTES: usize = 16 * 1024;

pub(crate) const FALLBACK_QUEUED_REPLY: &str =
    "Proposed action queued for administrator review in the Approval Inbox.";
const FALLBACK_INVALID_PROPOSAL_REPLY: &str =
    "No executable action could be proposed for that request.";
const FALLBACK_UNAUTHORIZED_PROPOSAL_REPLY: &str =
    "Service action proposals are not permitted for this session.";

pub(crate) const PROPOSAL_SYSTEM_PROMPT_INSTRUCTIONS: &str = "\
Service action proposals (administrator approval gate):
- You cannot execute commands directly. Every proposed service action requires explicit human approval in the Approval Inbox.
- Only propose an action when the administrator asks for remediation or a restart/stop is clearly warranted for an AetherFlow-managed service.
- To propose a single service action, include exactly one backtick fenced code block with info string `af-proposal` containing strict JSON:
```af-proposal
{\"action\":\"restart\",\"service\":\"<service-id>\",\"reason\":\"<brief rationale <=280 chars>\"}
```
- Allowed `action` values: `\"restart\"` or `\"stop\"` (never `\"start\"`).
- Only AetherFlow-managed services may be proposed; do not propose unmanaged host daemons, shared-vhost web apps (such as `nextcloud`, `rutorrent`, or `organizr`), or the embedded `aetherflow-frontend` UI (served by `aetherflow-api`).
- Core services (`aetherflow-api`, `aetherflow-runner`, `apache2`) may only be proposed for `\"restart\"`, never `\"stop\"`.
- Never emit more than one `af-proposal` block in a single reply, and omit the block completely when only answering questions or diagnosing.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceActionProposal {
    pub(crate) verb: &'static str,
    pub(crate) service: String,
    pub(crate) canonical_action: String,
    pub(crate) classification: &'static str,
    pub(crate) title: String,
    pub(crate) impact: &'static str,
    pub(crate) rationale: String,
}

impl ServiceActionProposal {
    pub(crate) fn to_proposed_action(&self, action_id: i64) -> ProposedAction {
        let description = if self.rationale.is_empty() {
            format!("AI-proposed: {}", self.title)
        } else {
            self.rationale.clone()
        };
        ProposedAction {
            action_type: "system_action".to_string(),
            action_id,
            title: self.title.clone(),
            description,
            danger_level: self.classification.to_string(),
            impact: self.impact.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProposalValidationError {
    InvalidVerb(String),
    EmptyService,
    CoreServiceStopForbidden(String),
    ServiceControlRejected { code: &'static str, message: String },
}

impl fmt::Display for ProposalValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidVerb(verb) => {
                write!(
                    f,
                    "Unsupported proposal verb '{verb}'; allowed: restart, stop"
                )
            }
            Self::EmptyService => write!(f, "Proposal service target is empty"),
            Self::CoreServiceStopForbidden(service) => {
                write!(f, "Stopping core service '{service}' cannot be proposed")
            }
            Self::ServiceControlRejected { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for ProposalValidationError {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProposalPayload {
    action: String,
    service: String,
    #[serde(default)]
    reason: Option<String>,
}

fn is_unicode_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE007F
    )
}

/// Sanitizes untrusted model rationale text into a redacted single line of at most
/// `MAX_PROPOSAL_RATIONALE_CHARS` Unicode scalar values, stripping control and
/// invisible bidi/format (`Cf`) characters.
pub(crate) fn sanitize_proposal_rationale(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let redacted = af_services::redact_secrets(raw);
    let normalized: String = redacted
        .chars()
        .filter(|&c| !is_unicode_format_char(c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_PROPOSAL_RATIONALE_CHARS {
        return collapsed;
    }
    collapsed
        .chars()
        .take(MAX_PROPOSAL_RATIONALE_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn canonicalize_proposal_service_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let lower_stripped = lower.trim_end_matches(".service");
    match lower_stripped {
        "apache" => "apache2".to_string(),
        "aetherflow runner" => "aetherflow-runner".to_string(),
        _ => af_services::resolve_canonical_service_id(lower_stripped),
    }
}

fn server_owned_impact(canonical: &str, verb: &'static str) -> &'static str {
    if verb == "restart" {
        match canonical {
            "aetherflow-api" | "aetherflow-runner" => {
                "Core control-plane service will restart via a deferred transient unit; the dashboard will briefly disconnect."
            }
            "apache2" => {
                "Core web ingress service will restart; web dashboard and reverse-proxied apps may briefly disconnect."
            }
            _ => "Service will be temporarily unavailable during restart (5-30 seconds).",
        }
    } else {
        "Service will become unavailable until manually started."
    }
}

pub(crate) fn validate_service_action_proposal(
    verb: &str,
    service: &str,
    reason: Option<&str>,
) -> Result<ServiceActionProposal, ProposalValidationError> {
    let normalized_verb: &'static str = match verb.trim().to_ascii_lowercase().as_str() {
        "restart" => "restart",
        "stop" => "stop",
        other => return Err(ProposalValidationError::InvalidVerb(other.to_string())),
    };

    let canonical = canonicalize_proposal_service_id(service);
    if canonical.is_empty()
        || canonical.contains(':')
        || canonical
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ProposalValidationError::EmptyService);
    }

    // Current v4 installs serve the WASM frontend embedded inside `aetherflow-api`
    // and intentionally disable the legacy `aetherflow-frontend.service` unit.
    if canonical == "aetherflow-frontend" {
        return Err(ProposalValidationError::ServiceControlRejected {
            code: "EMBEDDED_SERVICE_CONTROL_UNSUPPORTED",
            message: "aetherflow-frontend is served by the AetherFlow API process and has no separate daemon to control".to_string(),
        });
    }

    let req = ServiceControlReq {
        action: normalized_verb.to_string(),
        managed_by: "systemd".to_string(),
        process: canonical.clone(),
    };
    let authorized_target =
        validate_service_control_target(&canonical, &req).map_err(|(_, code, message)| {
            ProposalValidationError::ServiceControlRejected { code, message }
        })?;

    let normalized_target = authorized_target.trim_end_matches(".service");
    let is_core = af_services::CORE_SERVICE_IDS.contains(&canonical.as_str())
        || af_services::CORE_SERVICE_IDS.contains(&normalized_target);
    if is_core && normalized_verb == "stop" {
        return Err(ProposalValidationError::CoreServiceStopForbidden(canonical));
    }

    let classification = if is_core { "critical" } else { "warn" };
    let verb_title = if normalized_verb == "restart" {
        "Restart"
    } else {
        "Stop"
    };
    let title = format!("{verb_title} {canonical}");
    let canonical_action = format!("{normalized_verb}_service:{canonical}:systemd");
    let impact = server_owned_impact(&canonical, normalized_verb);
    let rationale = sanitize_proposal_rationale(reason);

    Ok(ServiceActionProposal {
        verb: normalized_verb,
        service: canonical,
        canonical_action,
        classification,
        title,
        impact,
        rationale,
    })
}

struct ProposalBlock {
    start_line: usize,
    end_line: usize,
    payload: String,
    closed: bool,
}

fn parse_fence_open(line: &str) -> Option<(char, usize, &str)> {
    let bytes = line.as_bytes();
    let mut leading_spaces = 0usize;
    while leading_spaces < bytes.len() && bytes[leading_spaces] == b' ' {
        leading_spaces += 1;
    }
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let fence_ch = rest.chars().next()?;
    if fence_ch != '`' && fence_ch != '~' {
        return None;
    }
    let fence_len = rest.bytes().take_while(|&b| b == fence_ch as u8).count();
    if fence_len < 3 {
        return None;
    }
    let info = rest[fence_len..].trim();
    if fence_ch == '`' && info.contains('`') {
        return None;
    }
    Some((fence_ch, fence_len, info))
}

fn is_fence_close(line: &str, fence_ch: char, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let mut leading_spaces = 0usize;
    while leading_spaces < bytes.len() && bytes[leading_spaces] == b' ' {
        leading_spaces += 1;
    }
    if leading_spaces > 3 {
        return false;
    }
    let rest = &line[leading_spaces..];
    let count = rest.bytes().take_while(|&b| b == fence_ch as u8).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn scan_af_proposal_blocks(lines: &[&str]) -> Vec<ProposalBlock> {
    enum State<'a> {
        Outside,
        InOtherFence {
            fence_ch: char,
            fence_len: usize,
        },
        InProposal {
            fence_len: usize,
            start_line: usize,
            body_lines: Vec<&'a str>,
        },
    }

    let mut state = State::Outside;
    let mut blocks = Vec::new();

    for (idx, &line) in lines.iter().enumerate() {
        match &mut state {
            State::Outside => {
                if let Some((fence_ch, fence_len, info)) = parse_fence_open(line) {
                    if fence_ch == '`' && info.eq_ignore_ascii_case("af-proposal") {
                        state = State::InProposal {
                            fence_len,
                            start_line: idx,
                            body_lines: Vec::new(),
                        };
                    } else {
                        state = State::InOtherFence {
                            fence_ch,
                            fence_len,
                        };
                    }
                }
            }
            State::InOtherFence {
                fence_ch,
                fence_len,
            } => {
                if is_fence_close(line, *fence_ch, *fence_len) {
                    state = State::Outside;
                }
            }
            State::InProposal {
                fence_len,
                start_line,
                body_lines,
            } => {
                if is_fence_close(line, '`', *fence_len) {
                    blocks.push(ProposalBlock {
                        start_line: *start_line,
                        end_line: idx,
                        payload: body_lines.join("\n"),
                        closed: true,
                    });
                    state = State::Outside;
                } else {
                    body_lines.push(line);
                }
            }
        }
    }

    if let State::InProposal {
        start_line,
        body_lines,
        ..
    } = state
    {
        if !lines.is_empty() {
            blocks.push(ProposalBlock {
                start_line,
                end_line: lines.len() - 1,
                payload: body_lines.join("\n"),
                closed: false,
            });
        }
    }

    blocks
}

fn strip_blocks_from_lines(lines: &[&str], blocks: &[ProposalBlock]) -> String {
    let mut kept_lines: Vec<&str> = Vec::with_capacity(lines.len());
    let mut just_removed = false;

    for (idx, &line) in lines.iter().enumerate() {
        let in_block = blocks
            .iter()
            .any(|b| idx >= b.start_line && idx <= b.end_line);
        if in_block {
            just_removed = true;
            continue;
        }
        if just_removed
            && line.trim().is_empty()
            && kept_lines.last().is_none_or(|prev| prev.trim().is_empty())
        {
            continue;
        }
        just_removed = false;
        kept_lines.push(line);
    }

    while kept_lines.first().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.remove(0);
    }
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }

    kept_lines.join("\n")
}

/// Strips any `af-proposal` fenced code blocks from a reply without validating
/// or queueing proposals (used defensively when proposals are not permitted).
pub(crate) fn strip_proposal_fences(reply: &str) -> String {
    let lines: Vec<&str> = reply.lines().collect();
    let blocks = scan_af_proposal_blocks(&lines);
    if blocks.is_empty() {
        return reply.to_string();
    }
    let cleaned = strip_blocks_from_lines(&lines, &blocks);
    if cleaned.is_empty() {
        FALLBACK_UNAUTHORIZED_PROPOSAL_REPLY.to_string()
    } else {
        cleaned
    }
}

pub(crate) struct ProposalExtraction {
    pub(crate) visible_reply: String,
    pub(crate) proposal: Option<ServiceActionProposal>,
    pub(crate) had_proposal_block: bool,
}

/// Extracts and validates at most one strict fenced `af-proposal` JSON block
/// from an assistant reply, also reporting whether any `af-proposal` block was present.
pub(crate) fn extract_structured_proposal_detailed(reply: &str) -> ProposalExtraction {
    let lines: Vec<&str> = reply.lines().collect();
    let blocks = scan_af_proposal_blocks(&lines);
    if blocks.is_empty() {
        return ProposalExtraction {
            visible_reply: reply.to_string(),
            proposal: None,
            had_proposal_block: false,
        };
    }

    let cleaned = strip_blocks_from_lines(&lines, &blocks);

    let proposal = if blocks.len() == 1 && blocks[0].closed {
        let payload = blocks[0].payload.trim();
        if payload.is_empty() || payload.len() > MAX_PROPOSAL_JSON_BYTES {
            None
        } else {
            match serde_json::from_str::<RawProposalPayload>(payload) {
                Ok(raw) => validate_service_action_proposal(
                    &raw.action,
                    &raw.service,
                    raw.reason.as_deref(),
                )
                .ok(),
                Err(_) => None,
            }
        }
    } else {
        // Multiple blocks (ambiguous) or unclosed fence (malformed).
        None
    };

    let visible_reply = if cleaned.is_empty() {
        if proposal.is_some() {
            FALLBACK_QUEUED_REPLY.to_string()
        } else {
            FALLBACK_INVALID_PROPOSAL_REPLY.to_string()
        }
    } else {
        cleaned
    };

    ProposalExtraction {
        visible_reply,
        proposal,
        had_proposal_block: true,
    }
}

/// Extracts and validates at most one strict fenced `af-proposal` JSON block
/// from an assistant reply. Never scrapes plain prose.
#[cfg(test)]
pub(crate) fn extract_structured_proposal(reply: &str) -> (String, Option<ServiceActionProposal>) {
    let extracted = extract_structured_proposal_detailed(reply);
    (extracted.visible_reply, extracted.proposal)
}
