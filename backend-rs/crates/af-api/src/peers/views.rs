//! Conversions from database rows and peer-protocol bodies to the admin API types in
//! `af_models::api_cluster`.
//!
//! Every source is destructured without `..`, so a new or renamed column has to be mapped (or
//! dropped) here on purpose. The rows keep their own serialization because some of them also travel
//! in the versioned peer protocol.

use super::errors::PeerErrorBody;
use af_db::peers::{PeerExport, PeerMount, TranscodeWorker};
use af_models::api_cluster::{
    PeerErrorEnvelope, PeerExportView, PeerMountView, PeerTranscodeWorkerView,
    TranscodeRenderNodeView,
};
use af_transcode::capabilities::RenderNodeInfo;

pub(super) fn export_view(row: PeerExport) -> PeerExportView {
    let PeerExport {
        id,
        link_id,
        path,
        writable,
        squash_uid,
        squash_gid,
        created_at,
    } = row;
    PeerExportView {
        id,
        link_id,
        path,
        writable,
        squash_uid,
        squash_gid,
        created_at,
    }
}

pub(super) fn mount_view(row: PeerMount) -> PeerMountView {
    let PeerMount {
        id,
        link_id,
        remote_path,
        mount_path,
        unit_name,
        writable,
        purpose,
        state,
        last_error,
    } = row;
    PeerMountView {
        id,
        link_id,
        remote_path,
        mount_path,
        unit_name,
        writable,
        purpose,
        state,
        last_error,
    }
}

pub(super) fn transcode_worker_view(row: TranscodeWorker) -> PeerTranscodeWorkerView {
    let TranscodeWorker {
        link_id,
        enabled,
        weight,
        max_jobs,
        ffmpeg_version,
        encoders,
        render_node,
        parity_ok,
        parity_error,
    } = row;
    PeerTranscodeWorkerView {
        link_id,
        enabled,
        weight,
        max_jobs,
        ffmpeg_version,
        encoders,
        render_node,
        parity_ok,
        parity_error,
    }
}

pub(super) fn render_node_view(node: RenderNodeInfo) -> TranscodeRenderNodeView {
    let RenderNodeInfo {
        path,
        vendor_id,
        vendor,
        vaapi_driver,
        vaapi_decode_codecs,
        vaapi_encode_codecs,
        supports_vpp,
    } = node;
    TranscodeRenderNodeView {
        path,
        vendor_id,
        vendor,
        vaapi_driver,
        vaapi_decode_codecs,
        vaapi_encode_codecs,
        supports_vpp,
    }
}

pub(super) fn error_envelope(body: PeerErrorBody) -> PeerErrorEnvelope {
    let PeerErrorBody {
        code,
        server,
        step,
        message,
        action,
        request_id,
    } = body;
    PeerErrorEnvelope {
        code,
        server,
        step,
        message,
        action,
        request_id,
    }
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;
