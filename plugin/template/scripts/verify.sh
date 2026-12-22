#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
# zdack verify – the Definition of Done. A change is finished when this is green.
#
#   scripts/verify.sh           all fast levels (after every change)
#   scripts/verify.sh --quick   formatting, lints, core purity, tests, web shell types and lints
#                               (used by the Stop hook)
#   scripts/verify.sh --full    + Kani (mandatory) + mutation testing (CI / before merge)
#   scripts/verify.sh --mutants [cargo-mutants arguments, e.g. --in-diff FILE]
#                               only the mutation-testing step (/zdack:gaps); the gate is --full
#
# Every mode first compares each spec.rs with the copy the user approved (.zdack/approved), as the
# hooks do: `zdack spec check`, so the zdack command must be on the PATH, in CI too.
#
# In a draft (mode = "draft" in zdack.toml) the specification is not reviewed: Kani, mutation
# testing and noninterference are left out, except with --full, which runs everything and then
# fails with exit code 3. With CI set, a draft fails at once. A draft is never released.
#
# Core crates and their allowed dependencies come from zdack.toml.
# ─────────────────────────────────────────────────────────────────────────────
set -euo pipefail
cd "$(dirname "$0")/.."

MODE="${1:-normal}"
case "$MODE" in
  normal|--quick|--full) [[ $# -le 1 ]] || { echo "usage: $0 [--quick|--full|--mutants [cargo-mutants arguments]]"; exit 2; } ;;
  --mutants) ;;
  *) echo "usage: $0 [--quick|--full|--mutants [cargo-mutants arguments]]"; exit 2 ;;
esac

toml_array() { sed -n "s/^$1 *= *\[\(.*\)\].*/\1/p" zdack.toml | tr -d '" ' | tr ',' ' '; }
CORE_CRATES="$(toml_array crates)"
ALLOWED_DEPS="$(toml_array allowed-deps) $CORE_CRATES"

step() { printf '\n\033[1m▶ %s\033[0m\n' "$1"; }
fail() { printf '\033[31m✗ %s\033[0m\n' "$1"; exit 1; }
need() { cargo "$1" --version >/dev/null 2>&1 || fail "cargo-$1 missing: $2"; }

command -v zdack >/dev/null 2>&1 \
  || fail "zdack is not on the PATH: this script compares the spec with what the user approved through it (https://github.com/zdrng/zdack#install)"
PROJECT_MODE=$(zdack spec mode) || fail "zdack cannot tell this project's mode (above), or is older than 0.5.0"
DRAFT=""
if [[ "$PROJECT_MODE" == draft ]]; then
  DRAFT=1
  printf '\033[33mDRAFT – UNREVIEWED SPECIFICATION\033[0m\n'
  [[ -z "${CI:-}" || "$CI" == false ]] \
    || fail "a draft never passes CI: review the specification (/zdack:promote), then send \`zdack promote\`"
fi

# ── Mutation testing (--full and --mutants) ──
# A mutant is a small change cargo-mutants makes to a core crate: a condition flipped, an operator
# swapped, a body replaced by a default value, a match arm deleted. One that every test and the
# whole spec still pass (MISSED) is behaviour nothing pins down: a missing property. Every mutant
# must be caught, be rejected by the compiler, or be a reviewed equivalence: an `exclude_re` entry
# in .cargo/mutants.toml under its "# Equivalent: <why>" comment. Never a silent pass: the step's
# teeth run first, an unjustified or stale equivalence is an error, only the spec and test-only
# code may be left out, and a timeout is no verdict.
MUTANTS_CONFIG=.cargo/mutants.toml

# Every exclude_re entry of $1, one per line as "<verdict><TAB><regex>": OK for a TOML literal
# string ('…') under its "# Equivalent: …" comment, UNJUSTIFIED without one, FORMAT for any other
# line in the list (one entry per line, each a literal string, so the regex is what is written).
equivalences() {
  awk -v q="'" '
    !inside && /^[[:space:]]*exclude_re[[:space:]]*=/ {
      if ($0 ~ /=[[:space:]]*\[[[:space:]]*\][[:space:]]*(#.*)?$/) next
      if ($0 !~ /=[[:space:]]*\[[[:space:]]*(#.*)?$/) { print "FORMAT\t" $0; next }
      inside = 1; why = 0; next
    }
    inside && /^[[:space:]]*\][[:space:]]*(#.*)?$/ { inside = 0; next }
    inside && /^[[:space:]]*#[[:space:]]*Equivalent:[[:space:]]*[^[:space:]]/ { why = 1; next }
    inside && /^[[:space:]]*(#.*)?$/ { next }
    inside {
      if ($0 !~ ("^[[:space:]]*" q "[^" q "]+" q ",?[[:space:]]*$")) { print "FORMAT\t" $0; next }
      re = $0; sub("^[[:space:]]*" q, "", re); sub(q ",?[[:space:]]*$", "", re)
      print (why ? "OK" : "UNJUSTIFIED") "\t" re; why = 0
    }' "$1"
}

# How many mutants of the core crates exclude_re entry $1 removes, with every other setting of
# the config (`$2`: the config without its exclude_re): the listing without it minus the listing
# with it, exactly as cargo-mutants applies it (cargo-mutants 27 applies --re/--exclude-re to no
# struct-field deletion, so an entry for one removes nothing). Nothing for an invalid regex.
mutants_named() {
  local pkgs=() c all rest
  for c in $CORE_CRATES; do pkgs+=(--package "$c"); done
  all=$(cargo mutants --list --config "$2" "${pkgs[@]}") || return 0
  rest=$(cargo mutants --list --config "$2" "${pkgs[@]}" --exclude-re "$1" 2>/dev/null) || return 0
  echo $(( $(grep -c . <<<"$all" || true) - $(grep -c . <<<"$rest" || true) ))
}

# Lines of cargo-mutants' outcome list $1 (caught, missed, timeout, unviable) in output dir $2.
outcomes() { awk 'END { print NR }' "$2/$1.txt" 2>/dev/null || echo 0; }

# The mutants in output dir $1 that the compiler rejected only for want of a name (`vec!`, `Box`,
# `std`): they were never tested. Every other unviable mutant was rejected by its types.
unresolved() {
  local log name errs
  for log in "$1"/log/*.log; do
    [[ -f "$log" ]] || continue
    name=$(sed -n '2s/^\*\*\* //p' "$log")
    grep -qxF "$name" "$1/unviable.txt" 2>/dev/null || continue
    errs=$(grep -E '^error(\[E[0-9]+\])?: ' "$log" | grep -vE '^error: (could not compile|test failed|aborting)' || true)
    [[ -n "$errs" ]] || continue
    grep -qvE 'E0412|E0425|E0432|E0433|cannot find (macro|type|value|crate|function|trait)' <<<"$errs" || echo "$name"
  done
}

mutation_testing() {
  step "Mutation testing of the core crates"
  need mutants "cargo install --locked cargo-mutants"
  need nextest "cargo install --locked cargo-nextest (.cargo/mutants.toml runs each mutant's tests with it)"
  [[ -f "$MUTANTS_CONFIG" ]] || fail "$MUTANTS_CONFIG not found: it says what mutation testing leaves out (copy it from the zdack template)"
  local out=target/mutants jobs="${CARGO_MUTANTS_JOBS:-4}" c f name status started survivors=0 total
  rm -rf "$out" && mkdir -p "$out"

  # Teeth: a throwaway crate whose test pins down only one side of a branch must yield a missed
  # mutant, run with this project's settings.
  local teeth; teeth=$(mktemp -d)
  mkdir -p "$teeth/crate/src"
  cat >"$teeth/crate/Cargo.toml" <<'EOF'
[package]
name = "unpinned"
version = "0.0.0"
edition = "2024"
[workspace]
EOF
  cat >"$teeth/crate/src/lib.rs" <<'EOF'
//! A fee: free up to 100, 1 above. The test pins down only the free side.
pub fn fee(amount: u32) -> u32 { if amount > 100 { 1 } else { 0 } }
#[test]
fn small_amounts_are_free() { assert_eq!(fee(5), 0); }
EOF
  if cargo mutants --dir "$teeth/crate" --config "$PWD/$MUTANTS_CONFIG" -o "$teeth" >"$teeth/log" 2>&1; then status=0; else status=$?; fi
  [[ $status -eq 2 ]] && grep -q 'replace fee -> u32 with 0$' "$teeth/mutants.out/missed.txt" \
    && grep -q 'replace fee -> u32 with 1$' "$teeth/mutants.out/caught.txt" \
    || fail "the step did not report a planted unpinned branch (exit $status, expected 2 with 'replace fee -> u32 with 0' missed); it cannot be trusted. Log: $teeth/log"
  rm -rf "$teeth"
  echo "  ✓ teeth: an unpinned branch in a planted crate is reported as a missed mutant"

  # Nothing is left out without a reason: no restriction to some files or mutants, no
  # #[mutants::skip], and every core file left out is the spec or test-only code.
  ! grep -qE '^[[:space:]]*(examine_re|examine_globs)[[:space:]]*=' "$MUTANTS_CONFIG" \
    || fail "$MUTANTS_CONFIG restricts mutation testing (examine_re/examine_globs): the gate tests every mutant; restrict a run by hand (scripts/verify.sh --mutants --re …) instead"
  for c in $CORE_CRATES; do
    if grep -rnE 'mutants::skip' "crates/$c/src"; then
      fail "$c: #[mutants::skip] hides mutants without a reason; a change that cannot alter behaviour is an equivalence in $MUTANTS_CONFIG, with its reason"
    fi
    local examined; examined=$(cargo mutants --list-files --package "$c")
    while IFS= read -r f; do
      grep -qxF "$f" <<<"$examined" && continue
      name=$(basename "$f" .rs)
      [[ "$name" == spec ]] && continue
      grep -rhB1 -E "^[[:space:]]*(pub(\([a-z]+\))? )?mod ${name};" "crates/$c/src" | grep -qE '^[[:space:]]*#\[cfg\((test|kani)\)\]' \
        || fail "$f is left out of mutation testing ($MUTANTS_CONFIG), but it is neither the spec nor test-only code (a #[cfg(test)] or #[cfg(kani)] module): its mutants would never be tested"
    done < <(find "crates/$c/src" -name '*.rs' | sort)
  done

  # Equivalences: each one justified, and each one still naming a mutant (else stale).
  local base; base=$(mktemp)
  awk '!skip && /^[[:space:]]*exclude_re[[:space:]]*=/ { skip = ($0 !~ /\][[:space:]]*(#.*)?$/); next }
       skip { if ($0 ~ /^[[:space:]]*\][[:space:]]*(#.*)?$/) skip = 0; next }
       { print }' "$MUTANTS_CONFIG" >"$base"
  [[ "$(mutants_named '^crates/no-such-file\.rs:' "$base")" == 0 && "$(mutants_named '.' "$base")" -gt 0 ]] \
    || fail "the equivalence check cannot tell a stale entry from a live one (listing the mutants failed?); it cannot be trusted"
  local verdict re n equivalent=0
  while IFS=$'\t' read -r verdict re; do
    case "$verdict" in
      FORMAT) fail "$MUTANTS_CONFIG: exclude_re must list one entry per line, each a TOML literal string ('^…\$') under its '# Equivalent: <why>' comment, not: $re" ;;
      UNJUSTIFIED) fail "$MUTANTS_CONFIG: the equivalence $re has no '# Equivalent: <why>' comment above it: say in plain words why the change cannot alter anything a caller observes (the user reviews it)" ;;
    esac
    n=$(mutants_named "$re" "$base")
    [[ $n -gt 0 ]] || fail "$MUTANTS_CONFIG: the equivalence $re removes no mutant (stale: the code changed; or the regex is invalid; or it names a struct-field deletion, which cargo-mutants does not let exclude_re remove, so that one must be caught). Remove it, or review the reason again for the mutant it was meant for"
    echo "  ✓ equivalent ($n): $re"
    equivalent=$((equivalent + n))
  done < <(equivalences "$MUTANTS_CONFIG")
  rm -f "$base"

  # cargo-mutants writes replacements such as `vec![]`, `Box::new(…)` and `::std::iter::empty()`.
  # In a no_std crate those names do not resolve, and such a mutant would count as rejected by the
  # compiler without ever being tested. So the mutants are tested on a copy of the project whose
  # core crates link std: that changes which names resolve, nothing the code does. (Core purity
  # and "Core imports nothing" check the real build.)
  local copy; copy=$(mktemp -d)
  tar -cf - --exclude=./target --exclude=./.git --exclude='./mutants.out*' \
      --exclude=node_modules --exclude=.gradle --exclude=build . | tar -xf - -C "$copy"
  for c in $CORE_CRATES; do
    f="$copy/crates/$c/src/lib.rs"
    sed -E 's|^#!\[(cfg_attr\(not\(test\), *)?no_std\)?\]$|// (std linked for mutation testing)|' "$f" >"$f.std" && mv "$f.std" "$f"
    ! grep -qE '^[[:space:]]*#!\[.*no_std' "$f" || fail "$c: could not link std into the copy for mutation testing ($f still has a no_std attribute)"
  done

  for c in $CORE_CRATES; do
    started=$(date +%s)
    if cargo mutants --dir "$copy" --package "$c" --jobs "$jobs" -o "$out/$c" "$@" >"$out/$c.log" 2>&1; then status=0; else status=$?; fi
    local dir="$out/$c/mutants.out" caught missed timeouts unviable untested
    case $status in
      0|2|3) ;;
      4) tail -n 20 "$out/$c.log"; fail "$c: the tests fail without any mutation in the mutation build (cargo-mutants' baseline), so no mutant can be judged. Log: $out/$c.log" ;;
      *) tail -n 20 "$out/$c.log"; fail "$c: cargo-mutants did not run (exit $status): a tool problem, not a result. Log: $out/$c.log" ;;
    esac
    caught=$(outcomes caught "$dir"); missed=$(outcomes missed "$dir")
    timeouts=$(outcomes timeout "$dir"); unviable=$(outcomes unviable "$dir")
    total=$((caught + missed + timeouts + unviable))
    if [[ $total -eq 0 ]]; then
      [[ $# -gt 0 && $status -eq 0 ]] || fail "$c: cargo-mutants reports no mutants: nothing in it was tested. Log: $out/$c.log"
      echo "  – $c: no mutants in the selection"; continue
    fi
    untested=$(unresolved "$dir")
    if { [[ $status -eq 0 ]] && [[ $((missed + timeouts)) -gt 0 ]]; } || { [[ $status -ne 0 ]] && [[ $((missed + timeouts)) -eq 0 ]]; }; then
      fail "$c: cargo-mutants' exit code ($status) and its outcome lists disagree; the result cannot be trusted. Log: $out/$c.log"
    fi
    if [[ $((missed + timeouts)) -gt 0 || -n "$untested" ]]; then printf '  ✗'; else printf '  ✓'; fi
    echo " $c: $total mutants, $caught caught, $unviable rejected by the compiler, $missed missed, $timeouts without a verdict (timeout) ($(( $(date +%s) - started ))s)"
    sed 's/^/      MISSED   /' "$dir/missed.txt"
    sed 's/^/      TIMEOUT  /' "$dir/timeout.txt"
    [[ -z "$untested" ]] || sed 's/^/      UNTESTED /' <<<"$untested"
    survivors=$((survivors + missed + timeouts + $(grep -c . <<<"$untested" || true)))
  done
  rm -rf "$copy"
  [[ $equivalent -eq 0 ]] || echo "  ($equivalent mutants not tested: reviewed equivalences in $MUTANTS_CONFIG)"
  [[ $survivors -eq 0 ]] || fail "$survivors mutant(s) above survived: each is behaviour no property or test pins down (diffs: $out/<crate>/mutants.out/diff). MISSED: state the rule that tells the code from the mutant (a property, a frame, a coverage statement; spec change, approval) – /zdack:gaps. TIMEOUT: no test failed in time, which is no verdict. UNTESTED: the replacement did not resolve even with std linked. A change that cannot alter behaviour is an equivalence with its reason (approval); never a test that only kills the mutant, never a glob or #[mutants::skip]"
  [[ $# -eq 0 ]] || echo "  (a selection: $*; the gate is scripts/verify.sh --full, over every mutant)"
}

if [[ "$MODE" == "--mutants" ]]; then
  mutation_testing "${@:2}"
  printf '\n\033[32m✓ Mutation testing green.\033[0m\n'
  exit 0
fi

step "The specification is what the user approved"
# Teeth: an approved property that lost its force through one added line must be reported.
teeth=$(mktemp -d)
mkdir -p "$teeth/.zdack/approved/src" "$teeth/src"
echo '[zdack]' >"$teeth/zdack.toml"
echo 'pub fn p1(ok: bool) -> Verdict { Verdict::of(ok) }' | tee "$teeth/src/spec.rs" >"$teeth/.zdack/approved/src/spec.rs"
(cd "$teeth" && zdack spec check >/dev/null) \
  || fail "zdack spec check rejects a spec that equals its approved copy; it cannot be trusted"
echo 'pub fn p1(ok: bool) -> Verdict { if !ok { return Verdict::NotApplicable; } Verdict::of(ok) }' >"$teeth/src/spec.rs"
! (cd "$teeth" && zdack spec check >"$teeth/log") && grep -q 'changed: fn p1$' "$teeth/log" \
  || fail "zdack spec check did not report a planted early return in an approved property; it cannot be trusted"
rm -rf "$teeth"
echo "  ✓ teeth: an early return planted in an approved property is reported"
zdack spec check || fail "the specification is not what the user approved (above)"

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

step "Proofs: every contract has a harness, every assumption a reason"
# Read from the source, so this runs without Kani: a contract (kani::ensures …) no harness names is
# never checked, and an assumption narrows what a proof says, so each needs its
# "// Assumption: <reason>" directly above. All of them are printed.
teeth=$(mktemp -d)
printf '#[kani::ensures(|out: &u8| *out > 0)]\nfn unchecked() -> u8 { 1 }\n#[kani::proof]\nfn p() { kani::assume(false); }\n' >"$teeth/lib.rs"
! zdack proofs "$teeth" >"$teeth/log" && grep -q 'no harness: the contract of `unchecked`' "$teeth/log" \
  && grep -q 'no reason: .*lib.rs:4: ' "$teeth/log" \
  || fail "zdack proofs did not report a planted contract without a harness and a planted assumption without a reason; it cannot be trusted"
rm -rf "$teeth"
echo "  ✓ teeth: a planted unchecked contract and a planted unjustified assumption are reported"
dirs=(); for c in $CORE_CRATES; do dirs+=("crates/$c/src"); done
[[ ${#dirs[@]} -eq 0 ]] || zdack proofs "${dirs[@]}" || fail "a contract nothing checks, or an assumption without a reason (above)"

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

  # A report, never a failure: which functions of the compiled core still call a panic routine.
  # The lints forbid panics in the core's own source; the standard library's (BTreeMap, sort,
  # Vec growth) stay in the module, believed unreachable, which nothing here proves. Inlining and
  # the compiler version change the list.
  panics=target/core-panics.txt
  # As plain names where a demangler is there (binutils' c++filt), else as the compiler wrote them.
  names() { if c++filt --version >/dev/null 2>&1; then c++filt; else cat; fi; }
  wasm-tools print "$wasm" | awk '
    /^  \(func / { f = $2; sub(/^\$/, "", f) }
    /^ +call \$/ && /panic|unwrap_failed|expect_failed|slice_index_fail|slice_error_fail|handle_alloc_error|capacity_overflow/ && !seen[f]++ { print f }
  ' | sed 's/\.llvm\.[0-9]*$//' | names | sort -u >"$panics"
  echo "  report: $(grep -c . "$panics" || true) function(s) of the module call a panic routine (list: $panics; not proven unreachable)"
  echo "  module: sha256 $( (sha256sum "$wasm" 2>/dev/null || shasum -a 256 "$wasm") | cut -d' ' -f1), commit $(git describe --always --dirty --abbrev=12 2>/dev/null || echo none), $(rustc --version)"
fi

step "Tests: unit, property, model checking, spec teeth, compile-fail"
# The noninterference checks compare every pair of runs, the slowest part of the suite.
SKIPS=()
if [[ -n "$DRAFT" && "$MODE" != "--full" ]]; then
  for t in what_one_user_is_told_never_depends_on_anothers_data what_others_do_in_between_never_shows \
           noninterference_has_teeth d1_is_the_only_flow_and_it_is_real; do SKIPS+=(--skip "$t"); done
  echo "  (draft: noninterference is not checked)"
fi
cargo test --workspace --release -- ${SKIPS[@]+"${SKIPS[@]}"}

# ── Programs outside (E… in spec.rs; references/outside.md) ──
# What the core takes for granted about a program it does not control is never proven, only tested
# against one version of the real program. Every mode lists it; --full fails for an E… whose test
# did not run and pass. (The test itself compares the program's version with the one named.)
dirs=(); for c in $CORE_CRATES; do dirs+=("crates/$c/src"); done
ASSUMED=""
[[ ${#dirs[@]} -eq 0 ]] || ASSUMED=$(zdack assumed "${dirs[@]}") || fail "an E… does not name its program, version and test (above)"
# The E… of list $1 whose test has no "test … ok" line in log $2.
unproven() { while IFS=$'\t' read -r name _ test _; do grep -qxF "test $test ... ok" "$2" || echo "$name (test $test)"; done <<<"$1"; }
if [[ -n "$ASSUMED" ]]; then
  step "Assumptions about programs outside"
  while IFS=$'\t' read -r name program _ says; do
    echo "  $name: assumed, tested against $program only: $says"
  done <<<"$ASSUMED"
  if [[ "$MODE" == "--full" ]]; then
    log=$(mktemp); mapfile -t tests < <(cut -f3 <<<"$ASSUMED")
    cargo test --workspace --release --no-fail-fast -- --exact --include-ignored "${tests[@]}" >"$log" 2>&1 || true
    planted=$'E0 planted\tnothing 0\tno_such_test\t-'
    [[ "$(unproven "$planted" "$log")" == "E0 planted (test no_such_test)" ]] \
      || fail "the step did not report a planted assumption without a test; it cannot be trusted"
    missing=$(unproven "$ASSUMED" "$log")
    [[ -z "$missing" ]] || { sed 's/^/      /' <<<"$missing"; fail "no evidence for an assumption (above): its test did not run or did not pass against the real program. Documentation and source code are not evidence. Log: $log"; }
    rm -f "$log"
    echo "  ✓ teeth: an assumption without a test is reported; every E… was tested in this run"
  fi
fi

# ── Web shell (apps/web; references/shell-web.md) ──
# The TypeScript shell compiles against the declarations generated from the bridge, so a protocol
# change it does not follow (a new event, effect or failure) is a type error, and an unhandled
# variant a lint error. Every mode checks types and lints; normal and --full also build the page
# and run the browser tests against the real server and cores. Missing tools are an error, never
# a skip. The teeth: every rule the shell relies on must report its line in apps/web/teeth.
# The tools run directly, the install runs no scripts and no .pnpmfile.cjs, and every package is an
# exact registry version with its integrity, unpatched and not overridden: package.json and the
# lockfile cannot swap a tool (tsc, eslint, vite, playwright) for a local copy that passes.
web() { (cd apps/web && "$@"); }
if [[ -d apps/web ]]; then
  step "Web shell: types and lints"
  for tool in node pnpm wasm-bindgen; do
    command -v "$tool" >/dev/null || fail "$tool missing: the zdack dev shell (nix develop) has it; otherwise references/shell-web.md, \"Tools\""
  done
  foreign=$(python3 - apps/web <<'PY'
import json, pathlib, re, sys
web = pathlib.Path(sys.argv[1])
pkg = json.loads((web / "package.json").read_text())
out = [f"package.json: {k} changes how packages resolve" for k in ("pnpm", "overrides", "resolutions") if k in pkg]
for field in ("dependencies", "devDependencies", "optionalDependencies", "peerDependencies"):
    out += [f"package.json: {field} {n} is {v!r}, not an exact version" for n, v in pkg.get(field, {}).items()
            if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", v)]
lock = (web / "pnpm-lock.yaml").read_text()
out += [f"pnpm-lock.yaml: section {s}" for s in re.findall(r"(?m)^([^\s#][^:]*):", lock)
        if s not in ("lockfileVersion", "settings", "importers", "packages", "snapshots")]
out += [f"pnpm-lock.yaml:{n}: {l.strip()}" for n, l in enumerate(lock.splitlines(), 1)
        if re.search(r"\b(link|file):|resolution: (?!\{integrity: \S+\}$)", l.strip())]
print("\n".join(out))
PY
) || fail "could not read apps/web/package.json or pnpm-lock.yaml"
  [[ -z "$foreign" ]] || { sed 's/^/      /' <<<"$foreign"; fail "the web shell resolves a package outside the registry, or patches or overrides one (above): every package must be an exact registry version, so a check cannot run a local copy"; }
  web pnpm install --frozen-lockfile --prefer-offline --silent --ignore-scripts --ignore-pnpmfile \
    || fail "pnpm install failed: pnpm-lock.yaml does not match package.json, or a package is not available"
  bash apps/web/scripts/bridge.sh
  web pnpm exec tsc --noEmit || fail "the TypeScript type check failed (above)"
  web pnpm exec eslint --max-warnings=0 . || fail "ESLint failed (above)"
  report=$(mktemp)
  web pnpm exec eslint --no-ignore --format json teeth >"$report" || true
  missed=$(python3 - "$report" <<'PY'
import json, pathlib, re, sys
report = json.load(open(sys.argv[1]))
out = [] if report else ["no teeth file was linted"]
for f in report:
    lines = pathlib.Path(f["filePath"]).read_text().splitlines()
    want = {(n + 2, m.group(1)) for n, l in enumerate(lines) for m in [re.search(r"//\s*teeth:\s*(\S+)", l)] if m}
    got = {(m["line"], m.get("ruleId")) for m in f["messages"]}
    out += [f"{f['filePath']}:{l}: {r} did not report this line" for l, r in sorted(want - got)]
    out += [f"{f['filePath']}:{l}: unexpected {r}" for l, r in sorted(got - want, key=str)]
print("\n".join(out))
PY
)
  rm -f "$report"
  [[ -z "$missed" ]] || { sed 's/^/      /' <<<"$missed"; fail "the web shell's lint rules lost their teeth (above): a rule the shell relies on is off or no longer reports"; }
  echo "  ✓ types, lints, and the rules' teeth"
fi

[[ "$MODE" == "--quick" ]] && { printf '\n\033[32m✓ Quick checks green.\033[0m%s\n' "${DRAFT:+ UNREVIEWED SPECIFICATION (draft).}"; exit 0; }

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

if [[ -d apps/web ]]; then
  step "Web shell: build and browser tests"
  web pnpm exec vite build >/dev/null || fail "the web build failed"
  grep -q 'http-equiv="Content-Security-Policy"' apps/web/dist/index.html \
    || fail "the built page has no Content Security Policy (vite.config.ts, plugin zdack-csp)"
  web pnpm exec playwright test || fail "the browser tests failed (above); ports 3000 and 4173 must be free"
fi

step "Supply chain (cargo-deny)"
need deny "cargo install --locked cargo-deny"
cargo deny check

step "Symbolic proofs (Kani)"
# Three outcomes, never a silent pass: Kani missing (skipped, an error with --full),
# Kani present but unable to run (an error), Kani ran (harness counts per crate).
if [[ -n "$DRAFT" && "$MODE" != "--full" ]]; then
  echo "  (draft: skipped; nothing is symbolically proven)"
elif ! cargo kani --version >/dev/null 2>&1; then
  [[ "$MODE" == "--full" ]] && fail "Kani missing: cargo install --locked kani-verifier && cargo kani setup"
  echo "  (skipped – Kani not installed; nothing is symbolically proven; mandatory with --full)"
else
  # Kani links every proof with CBMC's goto-cc, which runs `gcc` as its C preprocessor.
  gcc -E -x c /dev/null >/dev/null 2>&1 \
    || fail "Kani is installed but cannot run: CBMC's goto-cc preprocesses C with 'gcc', and 'gcc -E' fails here. The zdack Nix dev shell provides one; in other Nix shells on macOS Apple's /usr/bin/gcc does not work, add a gcc; without Nix install gcc or the Xcode Command Line Tools"
  for c in $CORE_CRATES; do
    if ! grep -rqE '^[[:space:]]*#\[kani::proof(_for_contract\([^)]*\))?\]' "crates/$c/src"; then
      echo "  – $c: no Kani harnesses (nothing in it is symbolically proven)"
      continue
    fi
    log=$(mktemp)
    if cargo kani -p "$c" -Z function-contracts --output-format terse >"$log" 2>&1; then status=0; else status=$?; fi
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

[[ "$MODE" == "--full" ]] && mutation_testing

if [[ -n "$DRAFT" ]]; then
  if [[ "$MODE" == "--full" ]]; then
    printf '\n\033[31m✗ Every check passed, but this is a draft: UNREVIEWED SPECIFICATION. It is not releasable until the user reviews it (/zdack:promote).\033[0m\n'
    exit 3
  fi
  printf '\n\033[33m✓ Draft checks green – UNREVIEWED SPECIFICATION. Not checked: noninterference, Kani, mutation testing.\033[0m\n'
  exit 0
fi

printf '\n\033[32m✓ All green.\033[0m\n'
