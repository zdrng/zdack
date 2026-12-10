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

# One line per import of WebAssembly module $1, as wasm-tools prints it. Cross-checked against
# the import count of the module's sections, so a changed output format cannot hide an import.
wasm_imports() {
  local wat listed count
  wat=$(wasm-tools print "$1") || { echo "wasm-tools cannot read $1" >&2; return 1; }
  count=$(wasm-tools objdump "$1" | awk '$1 == "imports" { print $(NF-1) }')
  listed=$(grep -E '^[[:space:]]*\(import ' <<<"$wat" | sed 's/^[[:space:]]*//' || true)
  [[ $(grep -c . <<<"$listed") -eq ${count:-0} ]] \
    || { echo "$1 has ${count:-0} imports, the listing shows $(grep -c . <<<"$listed")" >&2; return 1; }
  printf '%s' "$listed"
}
# The [lints] of Cargo.toml $1 from its `[$2lints.rust]` header on, without comments.
lint_table() {
  sed -n "/^\[${2}lints\.rust\]/,\$p" "$1" | sed -e 's/[[:space:]]*#.*$//' -e '/^$/d' -e 's/^\[workspace\./[/'
}

if [[ "$MODE" != "--quick" ]]; then
  step "Core imports nothing: ${CORE_CRATES:-<none>} linked into one WebAssembly module"
  # In WebAssembly every way out of a module (clock, randomness, files, network, environment,
  # a logger) is an import. crates/core-probe links every core crate into one module for
  # wasm32v1-none, a target without std, and calls their entry points; the module must import
  # nothing. Never a silent pass: a missing tool or target is an error, a planted import must be
  # reported first (the check's teeth), and every core crate must be in the module.
  probe=crates/core-probe
  [[ -f "$probe/Cargo.toml" ]] \
    || fail "$probe not found: it links every core crate into one WebAssembly module (copy it from the zdack template)"
  command -v wasm-tools >/dev/null 2>&1 \
    || fail "wasm-tools missing: the zdack Nix dev shell provides it; otherwise cargo install --locked wasm-tools"
  wasm_build() { # cargo build for wasm32v1-none; on failure, say what the failure can mean
    local log; log=$(mktemp)
    cargo build --release --target wasm32v1-none "$@" >"$log" 2>&1 && { rm -f "$log"; return 0; }
    grep -E '^(error|  = note: .*(undefined symbol|not found))' "$log" | head -n 10
    fail "no WebAssembly module was built. A missing wasm32v1-none target ('rustup target add wasm32v1-none'; the Nix dev shell's rustc has it) or linker ('lld', in the Nix dev shell) is a tool problem. In the core probe, 'can't find crate for std' means a core crate or one of its dependencies needs std, and 'undefined symbol' that it calls a function from outside. Full log: $log"
  }

  # Teeth: a throwaway module whose dependency reads a clock through an import.
  teeth=$(mktemp -d)
  mkdir -p "$teeth/clock/src" "$teeth/probe/src"
  cat >"$teeth/clock/Cargo.toml" <<'EOF'
[package]
name = "clock"
version = "0.0.0"
edition = "2024"
EOF
  cat >"$teeth/clock/src/lib.rs" <<'EOF'
#![no_std]
#[link(wasm_import_module = "env")]
unsafe extern "C" { fn now() -> u64; }
pub fn now_ms() -> u64 { unsafe { now() } }
EOF
  cat >"$teeth/probe/Cargo.toml" <<'EOF'
[package]
name = "probe"
version = "0.0.0"
edition = "2024"
[lib]
crate-type = ["cdylib"]
[dependencies]
clock = { path = "../clock" }
[workspace]
EOF
  cat >"$teeth/probe/src/lib.rs" <<'EOF'
#![no_std]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! { core::arch::wasm32::unreachable() }
#[unsafe(no_mangle)]
extern "C" fn read_clock() -> u64 { clock::now_ms() }
EOF
  wasm_build --quiet --manifest-path "$teeth/probe/Cargo.toml" --target-dir "$teeth/target"
  planted=$(wasm_imports "$teeth/target/wasm32v1-none/release/probe.wasm") || fail "the import listing failed"
  grep -q '^(import "env" "now"' <<<"$planted" \
    || fail "the check did not report a planted import (env.now); it cannot be trusted. It listed: ${planted:-nothing}"
  rm -rf "$teeth"
  echo "  ✓ teeth: a planted clock import (env.now) is reported"

  # The probe holds every core crate and nothing else, under the workspace's lints.
  deps=$(cargo tree -p core-probe -e normal --depth 1 --prefix none | tail -n +2 | awk '{print $1}' | sort -u)
  for c in $CORE_CRATES; do
    [[ " $(echo $deps) " == *" $c "* ]] \
      || fail "$c: not a dependency of $probe, so its code is not in the module (add it and call its entry points)"
  done
  for d in $deps; do
    [[ " $CORE_CRATES " == *" $d "* ]] \
      || fail "$probe depends on '$d', which is not a core crate: the module would show its imports too"
  done
  grep -qxF 'unused_crate_dependencies = "deny"' <(lint_table "$probe/Cargo.toml" "") \
    && diff <(lint_table Cargo.toml workspace. | sed 's/^unsafe_code = "forbid"$/unsafe_code = "deny"/') \
            <(lint_table "$probe/Cargo.toml" "" | grep -vxF 'unused_crate_dependencies = "deny"') >/dev/null \
    || fail "$probe/Cargo.toml: its [lints] must be the workspace's, word for word, except unsafe_code = \"deny\" (for its two #[expect]ed pieces of glue) and unused_crate_dependencies = \"deny\""

  wasm_build --quiet -p core-probe
  cargo clippy --quiet -p core-probe --release --target wasm32v1-none -- -D warnings # its wasm-only glue
  wasm=target/wasm32v1-none/release/core_probe.wasm
  imports=$(wasm_imports "$wasm") || fail "the import listing failed"
  exports=$(wasm-tools print "$wasm" | sed -n 's/^[[:space:]]*(export "\([^"]*\)" (func .*/\1/p')
  for c in $CORE_CRATES; do
    grep -q "^${c//-/_}_" <<<"$exports" \
      || fail "$c: $probe exports no function named ${c//-/_}_…, so nothing shows its entry points are in the module"
  done
  if [[ -n "$imports" ]]; then
    sed 's/^/      /' <<<"$imports"
    fail "the core imports from outside the module (above): each import is a way out, and the function name says who declares it. Pass the value in as data, or return the request as an effect, instead"
  fi
  echo "  ✓ 0 imports; exports: $(echo $exports)"
fi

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
