#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
# zdack verify – the Definition of Done. A change is finished when this is green.
#
#   scripts/verify.sh           all fast levels (after every change)
#   scripts/verify.sh --quick   formatting, lints, core purity, tests (used by the Stop hook)
#   scripts/verify.sh --full    + Kani (mandatory) + mutation testing (CI / before merge)
#
# Core crates and their allowed dependencies come from zdack.toml.
# ─────────────────────────────────────────────────────────────────────────────
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${1:-normal}"
case "$MODE" in normal|--quick|--full) ;; *) echo "usage: $0 [--quick|--full]"; exit 2 ;; esac

toml_array() { sed -n "s/^$1 *= *\[\(.*\)\].*/\1/p" zdack.toml | tr -d '" ' | tr ',' ' '; }
CORE_CRATES="$(toml_array crates)"
ALLOWED_DEPS="$(toml_array allowed-deps) $CORE_CRATES"

step() { printf '\n\033[1m▶ %s\033[0m\n' "$1"; }
fail() { printf '\033[31m✗ %s\033[0m\n' "$1"; exit 1; }
need() { cargo "$1" --version >/dev/null 2>&1 || fail "cargo-$1 missing: $2"; }

step "Formatting"
cargo fmt --all --check

step "Lints (warnings = errors)"
cargo clippy --workspace --all-targets --all-features -- -D warnings

step "Core purity: ${CORE_CRATES:-<none>}"
for c in $CORE_CRATES; do
  lib="crates/$c/src/lib.rs"
  [[ -f "$lib" ]] || fail "$c: $lib not found (zdack.toml lists it as a core crate)"
  grep -qE '^#!\[(cfg_attr\(not\(test\), *)?no_std\)?\]' "$lib" \
    || fail "$c: must be no_std (#![cfg_attr(not(test), no_std)])"
  deps=$(cargo tree -p "$c" -e normal --depth 1 --prefix none 2>/dev/null | tail -n +2 | awk '{print $1}' | sort -u)
  for d in $deps; do
    [[ " $ALLOWED_DEPS " == *" $d "* ]] \
      || fail "$c: runtime dependency '$d' is not allowed (adding it to zdack.toml is a deliberate, reviewed decision)"
  done
  echo "  ✓ $c"
done

step "Tests: unit, property, model checking, spec teeth, compile-fail"
cargo test --workspace --release

[[ "$MODE" == "--quick" ]] && { printf '\n\033[32m✓ Quick checks green.\033[0m\n'; exit 0; }

step "Documentation"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --quiet

if [[ -d crates/bindings ]]; then
  step "Bridge: Kotlin bindings generate"
  cargo build -p bindings --quiet
  lib=$(find target/debug -maxdepth 1 \( -name 'libzdack_app.so' -o -name 'libzdack_app.dylib' -o -name 'zdack_app.dll' \) | head -n 1)
  [[ -n "$lib" ]] || fail "bindings library not found in target/debug"
  out=$(mktemp -d)
  cargo run --quiet -p bindgen --bin uniffi-bindgen -- generate --no-format \
    --library "$lib" --language kotlin --out-dir "$out" >/dev/null
  [[ -s "$out/uniffi/zdack_app/zdack_app.kt" ]] || fail "Kotlin bindings were not generated"
  rm -rf "$out"
  echo "  ✓ Kotlin bindings"
fi

step "Supply chain (cargo-deny)"
need deny "cargo install --locked cargo-deny"
cargo deny check

step "Symbolic proofs (Kani)"
if cargo kani --version >/dev/null 2>&1; then
  for c in $CORE_CRATES; do cargo kani -p "$c"; done
elif [[ "$MODE" == "--full" ]]; then
  fail "Kani missing: cargo install --locked kani-verifier && cargo kani setup"
else
  echo "  (skipped – Kani not installed; mandatory with --full)"
fi

if [[ "$MODE" == "--full" ]]; then
  step "Mutation testing of the core crates"
  need mutants "cargo install --locked cargo-mutants"
  for c in $CORE_CRATES; do cargo mutants --package "$c" --no-shuffle; done
fi

printf '\n\033[32m✓ All green.\033[0m\n'
