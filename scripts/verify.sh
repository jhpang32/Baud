#!/usr/bin/env bash
# Local verification script (mirrors .github/workflows/ci.yml)
set -euo pipefail

run_step() {
  local name="$1"
  shift
  printf '\n==> %s\n' "$name"
  "$@"
}

run_step "cargo check --locked --all-targets" cargo check --locked --all-targets
run_step "cargo clippy --locked --all-targets -- -D warnings" cargo clippy --locked --all-targets -- -D warnings
run_step "cargo test --locked (unit + mock serial E2E + headless GPUI UI)" cargo test --locked

if [[ "$(uname -s)" == "Darwin" ]]; then
  run_step "Validate macOS bundle script syntax" bash -n scripts/bundle_macos.sh
fi

printf '\nAll verification checks passed!\n'
