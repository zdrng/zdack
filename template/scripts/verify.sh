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
# Three outcomes, never a silent pass: Kani missing (skipped, an error with --full),
# Kani present but unable to run (an error), Kani ran (harness counts per crate).
if ! cargo kani --version >/dev/null 2>&1; then
  [[ "$MODE" == "--full" ]] && fail "Kani missing: cargo install --locked kani-verifier && cargo kani setup"
  echo "  (skipped – Kani not installed; nothing is symbolically proven; mandatory with --full)"
else
  # Kani links every proof with CBMC's goto-cc, which runs `gcc` as its C preprocessor.
  gcc -E -x c /dev/null >/dev/null 2>&1 \
    || fail "Kani is installed but cannot run: CBMC's goto-cc preprocesses C with 'gcc', and 'gcc -E' fails here. The zdack Nix dev shell provides one; in other Nix shells on macOS Apple's /usr/bin/gcc does not work, add a gcc; without Nix install gcc or the Xcode Command Line Tools"
  for c in $CORE_CRATES; do
    if ! grep -rqE '^[[:space:]]*#\[kani::proof\]' "crates/$c/src"; then
      echo "  – $c: no Kani harnesses (nothing in it is symbolically proven)"
      continue
    fi
    log=$(mktemp)
    if cargo kani -p "$c" --output-format terse >"$log" 2>&1; then status=0; else status=$?; fi
    summary=$(grep -E '^Complete - [0-9]+ successfully verified harnesses' "$log" | tail -n 1 || true)
    awk '/Checking harness/ { h = $NF; sub(/\.\.\.$/, "", h) }
         /^Failed Checks:/   { print "      " $0 }
         /^VERIFICATION:-/   { print "    " $2 " " h }' "$log"
    if [[ $status -eq 0 && -n "$summary" ]]; then
      echo "  ✓ $c: ${summary#Complete - }"
    elif [[ -n "$summary" ]]; then
      fail "$c: a Kani harness failed (${summary#Complete - }): a counterexample, an unwinding assertion or CBMC giving up (time, memory). Fix the logic, raise #[kani::unwind] deliberately, or prove a smaller value-level lemma; never delete the harness. Full log: $log"
    else
      tail -n 20 "$log"
      fail "$c: Kani is installed but did not run (exit $status, no verification result): a tool problem, not a proof result. Full log: $log"
    fi
    rm -f "$log"
  done
fi

if [[ "$MODE" == "--full" ]]; then
  step "Mutation testing of the core crates"
  need mutants "cargo install --locked cargo-mutants"
  for c in $CORE_CRATES; do cargo mutants --package "$c" --no-shuffle; done
fi

printf '\n\033[32m✓ All green.\033[0m\n'
