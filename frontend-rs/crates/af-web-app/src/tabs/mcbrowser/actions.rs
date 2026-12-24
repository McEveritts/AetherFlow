use super::*;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_core::models::api_files::{
    Action, ActionResponse, CopyMoveRequest, CopyMoveResponse, CreateDirectoryRequest,
    CreateFileRequest, DeleteRecursiveRequest, DeleteSuccessResponse, InfoResponse,
    MutationSuccessResponse, OperationConflictPolicy,
};
use af_web_ui::{Icon, IconName};
use serde::Serialize;

pub(super) fn action_requires_files_write(kind: &str) -> bool {
    kind != "info"
}

/// One request of a file operation.
#[derive(Clone, Debug, PartialEq)]
enum OperationRequest {
    CreateFolder(CreateDirectoryRequest),
    CreateFile(CreateFileRequest),
    Action(Action),
    Info { path: String },
    Copy(CopyMoveRequest),
    Move(CopyMoveRequest),
    DeleteTree(DeleteRecursiveRequest),
    Delete { path: String },
}

impl OperationRequest {
    async fn send(&self) -> Result<OperationAnswer, ApiError> {
        let api = ApiClient;
        Ok(match self {
            Self::CreateFolder(request) => OperationAnswer::Created(
                api.post_typed(&format!("{BASE}/directory"), Some(&json_body(request)))
                    .await?,
            ),
            Self::CreateFile(request) => OperationAnswer::Created(
                api.post_typed(&format!("{BASE}/file"), Some(&json_body(request)))
                    .await?,
            ),
            Self::Action(request) => OperationAnswer::Action(
                api.post_typed(&format!("{BASE}/actions"), Some(&json_body(request)))
                    .await?,
            ),
            Self::Info { path } => OperationAnswer::Info(
                api.get_typed(&format!(
                    "{BASE}/info?path={}&checksum=sha256",
                    encode(path)
                ))
                .await?,
            ),
            Self::Copy(request) => OperationAnswer::CopiedOrMoved(
                api.post_typed(&format!("{BASE}/copy"), Some(&json_body(request)))
                    .await?,
            ),
            Self::Move(request) => OperationAnswer::CopiedOrMoved(
                api.post_typed(&format!("{BASE}/rename"), Some(&json_body(request)))
                    .await?,
            ),
            Self::DeleteTree(request) => OperationAnswer::Deleted(
                api.post_typed(
                    &format!("{BASE}/delete-recursive"),
                    Some(&json_body(request)),
                )
                .await?,
            ),
            Self::Delete { path } => OperationAnswer::Deleted(
                api.delete_typed(&format!("{BASE}/entry?path={}", encode(path)), None)
                    .await?,
            ),
        })
    }
}

/// What the server answered to an [`OperationRequest`]; shown as it is under the file list.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
enum OperationAnswer {
    Created(MutationSuccessResponse),
    CopiedOrMoved(CopyMoveResponse),
    Deleted(DeleteSuccessResponse),
    Action(ActionResponse),
    Info(InfoResponse),
}

impl OperationAnswer {
    fn accounting_pending(&self) -> bool {
        match self {
            Self::CopiedOrMoved(answer) => answer.accounting_pending,
            Self::Deleted(answer) => answer.accounting_pending,
            Self::Created(_) | Self::Action(_) | Self::Info(_) => false,
        }
    }
}

/// The outcome of one request of the last operation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct OperationResult {
    pub(super) path: String,
    status: &'static str,
    #[serde(flatten)]
    outcome: OperationOutcome,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
enum OperationOutcome {
    Done {
        details: OperationAnswer,
    },
    Failed {
        message: String,
        code: Option<String>,
        http_status: u16,
    },
}

impl OperationResult {
    fn new(path: String, answer: Result<OperationAnswer, ApiError>) -> Self {
        match answer {
            Ok(details) => Self {
                path,
                status: if details.accounting_pending() {
                    "Saved; accounting pending"
                } else {
                    "Success"
                },
                outcome: OperationOutcome::Done { details },
            },
            Err(failure) => Self {
                path,
                status: "Failed",
                outcome: OperationOutcome::Failed {
                    message: failure.message,
                    code: failure.code,
                    http_status: failure.status,
                },
            },
        }
    }

    pub(super) fn status(&self) -> &'static str {
        self.status
    }

    /// The server's answer, or the whole failed result, as indented JSON.
    pub(super) fn details(&self) -> String {
        match &self.outcome {
            OperationOutcome::Done { details } => serde_json::to_string_pretty(details),
            OperationOutcome::Failed { .. } => serde_json::to_string_pretty(self),
        }
        .unwrap_or_default()
    }
}

/// What the dialog collected for an operation. Paths are already validated.
struct Operation<'a> {
    kind: &'a str,
    targets: &'a [String],
    destination: String,
    format: String,
    recursive: bool,
}

impl Operation<'_> {
    /// The requests to send, each with the path its result is listed under.
    fn requests(self) -> Vec<(String, OperationRequest)> {
        let Self {
            kind,
            targets,
            destination,
            format,
            recursive,
        } = self;
        let one = |path: &str, request| vec![(path.to_owned(), request)];
        match (kind, targets) {
            ("folder", _) => one(
                &destination,
                OperationRequest::CreateFolder(CreateDirectoryRequest {
                    path: destination.clone(),
                    parents: false,
                }),
            ),
            ("file", _) => one(
                &destination,
                OperationRequest::CreateFile(CreateFileRequest {
                    path: destination.clone(),
                    content: Some(String::new()),
                }),
            ),
            ("archive", _) => one(
                &destination,
                OperationRequest::Action(Action::CreateArchive {
                    source_paths: targets.to_vec(),
                    destination_path: destination.clone(),
                    format,
                }),
            ),
            ("extract", [archive, ..]) => one(
                archive,
                OperationRequest::Action(Action::ExtractArchive {
                    archive_path: archive.clone(),
                    destination_dir: destination,
                }),
            ),
            ("checksums", [path, ..]) => one(
                path,
                OperationRequest::Action(Action::ComputeChecksums {
                    path: path.clone(),
                    algorithms: ["sha256", "md5", "sha1", "sha512"]
                        .map(str::to_owned)
                        .to_vec(),
                }),
            ),
            ("info", [path, ..]) => one(path, OperationRequest::Info { path: path.clone() }),
            _ => targets
                .iter()
                .filter_map(|source| {
                    let to = |target: String| CopyMoveRequest {
                        from: source.clone(),
                        to: target,
                        conflict: Some(OperationConflictPolicy::Error),
                        ..CopyMoveRequest::default()
                    };
                    let request = match kind {
                        "rename" => OperationRequest::Move(to(destination.clone())),
                        "move" => OperationRequest::Move(to(join(&destination, leaf(source)))),
                        "copy" => OperationRequest::Copy(to(join(&destination, leaf(source)))),
                        "delete" if recursive => {
                            OperationRequest::DeleteTree(DeleteRecursiveRequest {
                                path: source.clone(),
                            })
                        }
                        "delete" => OperationRequest::Delete {
                            path: source.clone(),
                        },
                        _ => return None,
                    };
                    Some((source.clone(), request))
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Actions {
    pub(super) open: RwSignal<bool>,
    pub(super) confirm: RwSignal<bool>,
    pub(super) kind: RwSignal<String>,
    pub(super) targets: RwSignal<Vec<String>>,
    pub(super) directory: RwSignal<String>,
    pub(super) destination: RwSignal<String>,
    pub(super) format: RwSignal<String>,
    pub(super) recursive: RwSignal<bool>,
    pub(super) busy: RwSignal<bool>,
    pub(super) write_ticket: RwSignal<u64>,
    pub(super) read_ticket: RwSignal<u64>,
    pub(super) failure: RwSignal<String>,
    pub(super) results: RwSignal<Vec<OperationResult>>,
    pub(super) selected: RwSignal<BTreeSet<String>>,
    pub(super) on_change: Callback<()>,
}
impl Actions {
    pub(super) fn new(selected: RwSignal<BTreeSet<String>>, on_change: Callback<()>) -> Self {
        Self {
            open: RwSignal::new(false),
            confirm: RwSignal::new(false),
            kind: RwSignal::new(String::new()),
            targets: RwSignal::new(vec![]),
            directory: RwSignal::new(String::new()),
            destination: RwSignal::new(String::new()),
            format: RwSignal::new("zip".into()),
            recursive: RwSignal::new(false),
            busy: RwSignal::new(false),
            write_ticket: RwSignal::new(0),
            read_ticket: RwSignal::new(0),
            failure: RwSignal::new(String::new()),
            results: RwSignal::new(vec![]),
            selected,
            on_change,
        }
    }
    pub(super) fn show(self, kind: &str, targets: Vec<String>, directory: String) {
        let context = app();
        let requires_write = action_requires_files_write(kind);
        if self.busy.get_untracked()
            || (requires_write && !context.can_write_area_untracked(PeerArea::Files))
            || (!requires_write && !context.can_read_area_untracked(PeerArea::Files))
        {
            return;
        }
        self.destination.set(match kind {
            "rename" => targets
                .first()
                .map(|path| leaf(path).to_owned())
                .unwrap_or_default(),
            "archive" => join(&directory, "archive.zip"),
            "copy" | "move" => directory.clone(),
            "extract" => {
                let filename = targets.first().map(|path| leaf(path)).unwrap_or("archive");
                let stem = ARCHIVES
                    .iter()
                    .filter_map(|(_, extension)| filename.strip_suffix(extension))
                    .min_by_key(|stem| stem.len())
                    .unwrap_or(filename);
                join(&directory, &format!("{stem}-extracted"))
            }
            _ => String::new(),
        });
        self.directory.set(directory);
        self.targets.set(targets);
        self.kind.set(kind.to_owned());
        self.format.set("zip".into());
        self.recursive.set(false);
        self.failure.set(String::new());
        self.open.set(true);
    }
    pub(super) fn run(self) {
        if self.busy.get_untracked() {
            return;
        }
        let kind = self.kind.get_untracked();
        let targets = self.targets.get_untracked();
        let raw = self.destination.get_untracked();
        let destination = match kind.as_str() {
            "folder" | "file" => name_path(&self.directory.get_untracked(), &raw),
            "rename" => targets
                .first()
                .ok_or_else(|| "Select one entry.".into())
                .and_then(|source| name_path(parent(source), &raw)),
            "archive" | "extract" => relative_path(&raw, false),
            "copy" | "move" => relative_path(&raw, true),
            _ => Ok(String::new()),
        };
        let destination = match destination {
            Ok(path) => path,
            Err(message) => {
                self.failure.set(message);
                return;
            }
        };
        if !matches!(kind.as_str(), "folder" | "file") && targets.is_empty() {
            self.failure
                .set("Select at least one file or folder.".into());
            return;
        }
        if matches!(kind.as_str(), "rename" | "extract" | "checksums" | "info")
            && targets.len() != 1
        {
            self.failure
                .set("This operation requires exactly one entry.".into());
            return;
        }
        let format = self.format.get_untracked();
        let recursive = self.recursive.get_untracked();
        let context = app();
        let requires_write = action_requires_files_write(kind.as_str());
        if (requires_write && !context.can_write_area_untracked(PeerArea::Files))
            || (!requires_write && !context.can_read_area_untracked(PeerArea::Files))
        {
            return;
        }
        let ticket_signal = if requires_write {
            self.write_ticket
        } else {
            self.read_ticket
        };
        ticket_signal.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = ticket_signal.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Files,
            requires_write,
            false,
            ticket_signal,
            ticket,
        );
        self.busy.set(true);
        self.failure.set(String::new());
        self.results.set(vec![]);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.busy, ticket_signal, ticket);
        spawn_local(async move {
            let requests = Operation {
                kind: &kind,
                targets: &targets,
                destination,
                format,
                recursive,
            }
            .requests();
            let mut failed = false;
            let mut retry_paths = vec![];
            for (path, request) in requests {
                if self.busy.try_get_untracked().is_none() || !fence.is_valid() {
                    return;
                }
                let answer = request.send().await;
                if self.busy.try_get_untracked().is_none() || !fence.is_valid() {
                    return;
                }
                failed |= answer.is_err();
                // A change is made even when its answer cannot be read, so it must not be
                // offered again.
                if answer.as_ref().err().is_none_or(is_decode_error) {
                    self.selected.update(|selection| {
                        selection.remove(&path);
                    });
                } else {
                    retry_paths.push(path.clone());
                }
                self.results
                    .update(|results| results.push(OperationResult::new(path, answer)));
            }
            if self.busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            self.confirm.set(false);
            self.on_change.run(());
            if failed {
                if matches!(kind.as_str(), "rename" | "copy" | "move" | "delete") {
                    self.targets.set(retry_paths);
                }
                self.failure.set("Some operations failed. Review the per-item results; successful changes have been retained.".into());
                context.toast(
                    tt(context, "Some file operations failed. Review the results."),
                    true,
                );
            } else {
                self.open.set(false);
                context.toast(tt(context, "File operation completed"), false);
            }
        });
    }
}
#[component]
pub(super) fn ActionsDialog(actions: Actions) -> impl IntoView {
    let context = app();
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        actions.write_ticket.update(|t| *t = t.wrapping_add(1));
        actions.read_ticket.update(|t| *t = t.wrapping_add(1));
        actions.busy.set(false);
        actions.open.set(false);
        actions.confirm.set(false);
        actions.failure.set(String::new());
        actions.results.set(vec![]);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            actions.write_ticket.update(|t| *t = t.wrapping_add(1));
            if action_requires_files_write(&actions.kind.get_untracked()) {
                actions.busy.set(false);
                actions.confirm.set(false);
                actions.open.set(false);
            }
        }
    });
    view! {
        <div class="af-mcb-op-host">
            <Modal open=actions.open title="File operation">
                <form
                    class="af-fx-dialog af-mcb-op-dialog"
                    on:submit=move |event: web_sys::SubmitEvent| {
                        event.prevent_default();
                        let kind = actions.kind.get_untracked();
                        let requires_write = action_requires_files_write(&kind);
                        if (requires_write && !context.can_write_area_untracked(PeerArea::Files))
                            || (!requires_write && !context.can_read_area_untracked(PeerArea::Files))
                        {
                            return;
                        }
                        if kind == "delete" {
                            actions.confirm.set(true);
                        } else {
                            actions.run();
                        }
                    }
                >
                    <div class="af-fx-dialog-head af-mcb-op-head">
                        <div class="af-mcb-op-meta">
                            <h2 class="af-mcb-op-kind">
                                {move || action_label(context, &actions.kind.get())}
                            </h2>
                            <Show when=move || !actions.targets.with(Vec::is_empty)>
                                <p class="af-mcb-op-targets">
                                    {move || {
                                        // The target value is emphasised as in the mockup; the
                                        // translated template keeps its word order around it.
                                        let targets = actions.targets.get().join(", ");
                                        let template = tt(context, "Target: {targets}");
                                        match template.split_once("{targets}") {
                                            Some((before, after)) => {
                                                let before = before.to_owned();
                                                let after = after.to_owned();
                                                view! {
                                                    {before}
                                                    <span class="af-mcb-op-target">{targets}</span>
                                                    {after}
                                                }
                                                .into_any()
                                            }
                                            None => {
                                                tt_with(
                                                    context,
                                                    "Target: {targets}",
                                                    &[("targets", &targets)],
                                                )
                                                .into_any()
                                            }
                                        }
                                    }}
                                </p>
                            </Show>
                        </div>
                        <button
                            type="button"
                            class="af-v2-icon-btn"
                            aria-label=move || tt(context, "Common.closeDialog")
                            on:click=move |_| actions.open.set(false)
                        >
                            <Icon name=IconName::X />
                        </button>
                    </div>
                    <div class="af-fx-dialog-body af-mcb-op-body">
                    <Show when=move || {
                        !matches!(actions.kind.get().as_str(), "delete" | "checksums" | "info")
                    }>
                        <label class="af-fx-field">
                            <span class="af-fx-field-label">
                                {move || tt(
                                    context,
                                    match actions.kind.get().as_str() {
                                        "folder" => "New folder name",
                                        "file" => "New file name",
                                        "rename" => "New name",
                                        "archive" => "Archive destination path (relative to root)",
                                        "extract" => {
                                            "New extraction folder (relative to root; must not exist)"
                                        }
                                        _ => "Destination folder (relative to root; empty for root)",
                                    },
                                )}
                            </span>
                            <input
                                class="af-v2-input af-v2-input--mono"
                                data-af-autofocus="true"
                                prop:value=move || actions.destination.get()
                                disabled=move || actions.busy.get()
                                on:input=move |event| {
                                    actions.destination.set(event_target_value(&event))
                                }
                            />
                        </label>
                    </Show>
                    <Show when=move || actions.kind.get() == "archive">
                        <label class="af-fx-field">
                            <span class="af-fx-field-label">{move || tt(context, "Archive format")}</span>
                            <select
                                class="af-fx-select"
                                prop:value=move || actions.format.get()
                                disabled=move || actions.busy.get()
                                on:change=move |event| {
                                    let format = event_target_value(&event);
                                    let extension = ARCHIVES
                                        .iter()
                                        .find(|(id, _)| *id == format)
                                        .map_or(".zip", |(_, extension)| *extension);
                                    let current = actions.destination.get_untracked();
                                    let stem = ARCHIVES
                                        .iter()
                                        .filter_map(|(_, extension)| current.strip_suffix(extension))
                                        .min_by_key(|stem| stem.len())
                                        .unwrap_or(&current);
                                    actions.format.set(format);
                                    actions.destination.set(format!("{stem}{extension}"));
                                }
                            >
                                {ARCHIVES
                                    .into_iter()
                                    .map(|(id, extension)| {
                                        view! { <option value=id>{extension}</option> }
                                    })
                                    .collect_view()}
                            </select>
                        </label>
                    </Show>
                    <Show when=move || actions.kind.get() == "delete">
                        <label class="af-fx-check">
                            <input
                                type="checkbox"
                                class="af-fx-cb"
                                prop:checked=move || actions.recursive.get()
                                disabled=move || actions.busy.get()
                                on:change=move |event| {
                                    actions.recursive.set(event_target_checked(&event))
                                }
                            />
                            <span>
                                {move || tt(
                                    context,
                                    "Recursively delete folders and their contents. Unchecked: only empty folders can be removed.",
                                )}
                            </span>
                        </label>
                    </Show>
                    <Show when=move || !actions.failure.with(String::is_empty)>
                        <div class="af-fx-callout" data-tone="bad" role="alert">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(context, &actions.failure.get())}
                            </span>
                        </div>
                    </Show>
                    <details class="af-fx-disc-sm">
                        <summary>
                            <FxIcon name=FxIconName::ChevronRight class="af-mcb-disc-chev" />
                            <span>{move || tt(context, "Per-item results")}</span>
                        </summary>
                        <Show
                            when=move || !actions.results.with(Vec::is_empty)
                            fallback=move || {
                                view! {
                                    <p class="af-mcb-op-empty">{move || tt(context, "No results yet")}</p>
                                }
                            }
                        >
                            <pre class="af-mcb-res-pre af-mcb-op-pre af-v2-scroll">
                                {move || {
                                    serde_json::to_string_pretty(&actions.results.get())
                                        .unwrap_or_default()
                                }}
                            </pre>
                        </Show>
                    </details>
                </div>
                <div class="af-fx-dialog-foot af-mcb-op-foot">
                    <button
                        type="submit"
                        class="af-v2-btn-primary"
                        disabled=move || {
                            let requires_write = action_requires_files_write(&actions.kind.get());
                            actions.busy.get()
                                || (requires_write && !context.can_write_area(PeerArea::Files))
                                || (!requires_write && !context.can_read_area(PeerArea::Files))
                        }
                    >
                        {move || tt(
                            context,
                            if actions.busy.get() {
                                "Working…"
                            } else if actions.kind.get() == "delete" {
                                "Review deletion…"
                            } else {
                                "Run operation"
                            },
                        )}
                    </button>
                </div>
            </form>
        </Modal>
        </div>
        {move || {
            actions
                .confirm
                .get()
                .then(|| {
                    view! {
                        <ConfirmDialog
                            open=actions.confirm
                            title="Permanently delete selected entries?"
                            danger=true
                            message=Signal::derive(move || tt_with(
                                context,
                                "Delete {count} selected entries{contents}? This cannot be undone.",
                                &[
                                    ("count", &actions.targets.with(Vec::len).to_string()),
                                    (
                                        "contents",
                                        &if actions.recursive.get() {
                                            tt(context, " and all their contents")
                                        } else {
                                            String::new()
                                        },
                                    ),
                                ],
                            ))
                            busy=actions.busy
                            on_confirm=Callback::new(move |()| actions.run())
                        />
                    }
                })
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn requests(kind: &str, targets: &[&str], destination: &str, recursive: bool) -> Vec<Value> {
        let targets: Vec<_> = targets.iter().map(|path| (*path).to_owned()).collect();
        Operation {
            kind,
            targets: &targets,
            destination: destination.into(),
            format: "zip".into(),
            recursive,
        }
        .requests()
        .into_iter()
        .map(|(path, request)| {
            let (endpoint, body) = match &request {
                OperationRequest::CreateFolder(body) => ("directory", json_body(body)),
                OperationRequest::CreateFile(body) => ("file", json_body(body)),
                OperationRequest::Action(body) => ("actions", json_body(body)),
                OperationRequest::Copy(body) => ("copy", json_body(body)),
                OperationRequest::Move(body) => ("rename", json_body(body)),
                OperationRequest::DeleteTree(body) => ("delete-recursive", json_body(body)),
                OperationRequest::Info { path } => ("info", json!(path)),
                OperationRequest::Delete { path } => ("entry", json!(path)),
            };
            json!([path, endpoint, body])
        })
        .collect()
    }

    #[test]
    fn operations_send_the_same_bodies_as_before() {
        assert_eq!(
            requests("folder", &[], "docs/new", false),
            [json!(["docs/new", "directory", {"path": "docs/new"}])]
        );
        assert_eq!(
            requests("file", &[], "a.txt", false),
            [json!(["a.txt", "file", {"path": "a.txt", "content": ""}])]
        );
        assert_eq!(
            requests("archive", &["a", "b"], "all.zip", false),
            [json!(["all.zip", "actions", {
                "action": "create_archive",
                "source_paths": ["a", "b"],
                "destination_path": "all.zip",
                "format": "zip",
            }])]
        );
        assert_eq!(
            requests("extract", &["a.zip"], "a", false),
            [json!(["a.zip", "actions", {
                "action": "extract_archive",
                "archive_path": "a.zip",
                "destination_dir": "a",
            }])]
        );
        assert_eq!(
            requests("checksums", &["a"], "", false),
            [json!(["a", "actions", {
                "action": "compute_checksums",
                "path": "a",
                "algorithms": ["sha256", "md5", "sha1", "sha512"],
            }])]
        );
        assert_eq!(
            requests("rename", &["docs/a"], "docs/b", false),
            [json!(["docs/a", "rename", {"from": "docs/a", "to": "docs/b", "conflict": "error"}])]
        );
        assert_eq!(
            requests("move", &["a", "docs/b"], "new", false),
            [
                json!(["a", "rename", {"from": "a", "to": "new/a", "conflict": "error"}]),
                json!(["docs/b", "rename", {"from": "docs/b", "to": "new/b", "conflict": "error"}]),
            ]
        );
        assert_eq!(
            requests("copy", &["a"], "", false),
            [json!(["a", "copy", {"from": "a", "to": "a", "conflict": "error"}])]
        );
        assert_eq!(
            requests("delete", &["a"], "", true),
            [json!(["a", "delete-recursive", {"path": "a"}])]
        );
        assert_eq!(
            requests("delete", &["a"], "", false),
            [json!(["a", "entry", "a"])]
        );
        assert_eq!(requests("extract", &[], "a", false), Vec::<Value>::new());
    }

    #[test]
    fn results_say_when_accounting_is_pending_or_the_request_failed() {
        let deleted = |accounting_pending| {
            OperationAnswer::Deleted(DeleteSuccessResponse {
                success: true,
                accounting_pending,
            })
        };
        assert_eq!(
            OperationResult::new("a".into(), Ok(deleted(false))).status(),
            "Success"
        );
        let pending = OperationResult::new("a".into(), Ok(deleted(true)));
        assert_eq!(pending.status(), "Saved; accounting pending");
        assert_eq!(
            json_body(&pending),
            json!({
                "path": "a",
                "status": "Saved; accounting pending",
                "details": {"success": true, "accounting_pending": true},
            })
        );
        let failed = OperationResult::new(
            "a".into(),
            Err(ApiError {
                status: 409,
                message: "exists".into(),
                code: Some("CONFLICT".into()),
            }),
        );
        assert_eq!(
            json_body(&failed),
            json!({
                "path": "a",
                "status": "Failed",
                "message": "exists",
                "code": "CONFLICT",
                "http_status": 409,
            })
        );
        assert!(failed.details().contains("\"http_status\": 409"));
    }
}
