#!/usr/bin/env bash
# Adds what the official Rust image lacks for frontend-rs-lint. GitLab's hosted machines start empty, our own
# runner has these tools. Keep the versions the same as in .github/workflows/ci.yml.
set -euo pipefail

bin_dir="$(dirname "$(command -v cargo)")"
work_dir="$(mktemp -d)"
trap 'rm -rf -- "${work_dir}"' EXIT

install_tool() { # program, SHA-256, URL
    curl --proto '=https' --proto-redir '=https' --fail --silent --show-error --location --retry 3 --output "${work_dir}/$1.tgz" "$3"
    printf '%s  %s\n' "$2" "${work_dir}/$1.tgz" | sha256sum --check --strict --quiet
    tar -xzf "${work_dir}/$1.tgz" -C "${bin_dir}" --strip-components=1 --no-same-owner --wildcards "*/$1"
}

rustup component add clippy rustfmt
rustup target add wasm32-unknown-unknown
install_tool cargo-deny 9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f \
    https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/cargo-deny-0.20.2-x86_64-unknown-linux-musl.tar.gz
install_tool cargo-audit 7fb9497f8594b389e5fce5ef9b92db08432996895b2e0c5a0167a69ed445c428 \
    https://github.com/rustsec/rustsec/releases/download/cargo-audit/v0.22.2/cargo-audit-x86_64-unknown-linux-musl-v0.22.2.tgz
