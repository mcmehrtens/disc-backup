#!/usr/bin/env bash
# Every check. CI's `verify` job runs exactly this; so does the pre-push hook.
# Needs rustup, uv and Docker. Every tool is pinned, and Renovate keeps the pins current.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

# renovate: datasource=docker depName=koalaman/shellcheck
SHELLCHECK_IMAGE="koalaman/shellcheck:v0.12.0@sha256:58f379f5dc85dd049c9795f66706745f7cf9c8638f5149f4a5b87c0d42de4149"
# renovate: datasource=docker depName=rhysd/actionlint
ACTIONLINT_IMAGE="rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667"
# renovate: datasource=pypi depName=ruff
RUFF_VERSION="0.17.8"
# renovate: datasource=pypi depName=zizmor
ZIZMOR_VERSION="1.33.1"
# renovate: datasource=crate depName=cargo-deny
CARGO_DENY_VERSION="0.22.3"

step() { printf '\n==> %s\n' "$*"; }
run_in() { docker run --rm -v "$PWD:/repo:ro" -w /repo "$@"; }

step "rustfmt"
cargo fmt --check

step "clippy"
cargo clippy --locked --all-targets -- --deny warnings

step "tests"
cargo test --locked --quiet

step "cargo-deny (vulnerabilities, licenses, sources)"
# Built once per version into .tools/, which CI caches.
deny=".tools/cargo-deny-$CARGO_DENY_VERSION"
if [[ ! -x $deny/bin/cargo-deny ]]; then
    cargo install --quiet --locked --root "$deny" "cargo-deny@$CARGO_DENY_VERSION"
fi
"$deny/bin/cargo-deny" --locked check

step "ruff"
uvx --quiet "ruff@$RUFF_VERSION" check

step "shellcheck"
run_in "$SHELLCHECK_IMAGE" --severity=warning nas-fix-perms tests/fakes/{ssh,sudo,rsync,ping,mount,ffprobe,sha256sum,caffeinate,nfs4xdr_getfacl,nfs4xdr_setfacl} scripts/*.sh .githooks/*

step "actionlint"
run_in "$ACTIONLINT_IMAGE" -color=false

# CI passes a read-only GH_TOKEN, which turns on zizmor's online checks: above all, that
# each pinned SHA really belongs to the action's repo and not to a fork of it, and that no
# action has a published vulnerability (Dependabot doesn't alert on SHA-pinned actions).
# Local runs stay offline, so your own GitHub token isn't handed to a tool.
step "zizmor (workflow security)"
if [[ -n ${GITHUB_ACTIONS:-} ]]; then
    uvx --quiet "zizmor@$ZIZMOR_VERSION" --format=github .github/workflows
else
    uvx --quiet "zizmor@$ZIZMOR_VERSION" --offline .github/workflows
fi

# With the image that the renovate workflow runs, so with the version that will read it. Not
# --strict: that also fails when Renovate would just write an option differently, and so
# could block the update of Renovate itself.
step "renovate.json is valid"
renovate_image=$(sed -n 's/^ *renovate-image: //p' .github/workflows/renovate.yaml)
run_in --entrypoint renovate-config-validator "${renovate_image:?not found in renovate.yaml}"

printf '\nAll checks passed.\n'
