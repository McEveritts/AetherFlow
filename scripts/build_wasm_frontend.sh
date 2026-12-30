#!/usr/bin/env bash
set -euo pipefail
export PATH="${WASM_TOOL_DIR:-/usr/local/lib/aetherflow-wasm-tools}/bin:${XDG_CACHE_HOME:-${HOME:-/tmp}/.cache}/aetherflow-wasm-tools/bin:${HOME:-/root}/.cargo/bin:${PATH}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
usage() {
  cat <<'EOF'
usage: scripts/build_wasm_frontend.sh [--fast] [--stage]

Builds the web bundle into frontend-rs/dist.

  --stage  also copy the bundle to web/dist (or to $FRONTEND_DIST_DIR)
  --fast   quick bundle for local work and browser tests: little optimization,
           incremental, no wasm-opt, no .gz and .br files. The bundle is larger
           and contains fast-bundle.txt, which release packaging refuses.
EOF
}
STAGE=0
FAST=0
for argument in "$@"; do
  case "${argument}" in
    --stage) STAGE=1 ;;
    --fast) FAST=1 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
done
# Release builds keep the default of 11; 6 compresses about 15x faster for local
# iteration. Reject a bad value here rather than after the WASM compile.
case "${AF_BROTLI_QUALITY-11}" in
  [0-9]|1[01]) ;;
  *) echo "error: AF_BROTLI_QUALITY must be an integer from 0 to 11, got '${AF_BROTLI_QUALITY}'" >&2; exit 2 ;;
esac
if [[ "${FAST}" == "1" ]]; then
  # AF_WASM_FAST tells finalize_wasm_assets.py to mark the bundle and to leave
  # out the compressed copies.
  export AF_WASM_FAST=1
  (
    cd "${ROOT_DIR}/frontend-rs"
    # Leptos then gives all views one type. The compiler is slow on the deeply
    # nested types of normal views. Without --release, Trunk skips wasm-opt.
    # The threads of wasm-bindgen mostly wait for each other in the memory
    # allocator. One thread writes the same files with a third of the CPU time.
    RUSTFLAGS="${RUSTFLAGS:-} --cfg erase_components" RAYON_NUM_THREADS="${RAYON_NUM_THREADS:-1}" \
      trunk build --release=false --cargo-profile wasm-fast
  )
else
  unset AF_WASM_FAST
  (
    cd "${ROOT_DIR}/frontend-rs"
    trunk build --release
  )
  # Publish the five lazy core catalogs as deterministic JSON with gzip/Brotli
  # sidecars, including when this script stages an existing Trunk output tree.
  python3 "${ROOT_DIR}/scripts/finalize_wasm_assets.py" --locales-only "${ROOT_DIR}/frontend-rs/dist"
fi
find "${ROOT_DIR}/frontend-rs/dist" -depth -name '.trunk*' -exec rm -rf -- {} +
find "${ROOT_DIR}/frontend-rs/dist" \( -type f -o -type l \) \( -name 'EGM.md' -o -name '*_DRIFT_REPORT.md' -o -name 'goldfish_review_report.md' \) -delete
if [[ "${FAST}" == "0" ]]; then
  cargo run --quiet --profile host-tool --locked --no-default-features --manifest-path "${ROOT_DIR}/frontend-rs/Cargo.toml" -p af-web-core --example compress-assets -- "${ROOT_DIR}/frontend-rs/dist"
fi
if [[ "${STAGE}" == "1" ]]; then
  source_dist="$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve(strict=True))' "${ROOT_DIR}/frontend-rs/dist")"
  FRONTEND_DIST_DIR="${FRONTEND_DIST_DIR:-${EMBED_DIST_DIR:-${ROOT_DIR}/web/dist}}"
  destination="$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve())' "${FRONTEND_DIST_DIR}")"
  # A configured output may already be the Trunk distribution. Never delete
  # the source bundle, including through a symlink or ancestor directory.
  if [[ "${destination}" == "${source_dist}" ]]; then
    exit 0
  fi
  if [[ "${destination}" == "/" || "${source_dist}" == "${destination}/"* ]]; then
    echo "error: staging destination contains the source output: ${destination}" >&2
    exit 2
  fi
  if [[ "${destination}" == "${source_dist}/"* ]]; then
    echo "error: staging destination is inside the source output: ${destination}" >&2
    exit 2
  fi
  mkdir -p "${destination}"
  # Remove obsolete bundles at cutover; preserve tracked placeholders.
  find "${destination}" -mindepth 1 -maxdepth 1 ! -name .keep -exec rm -rf -- {} +
  cp -a "${source_dist}/." "${destination}/"
  touch "${destination}/.keep"
fi
