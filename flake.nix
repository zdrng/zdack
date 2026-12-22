{
  description = "zdack – development environment (hook engine, adapters, Rust template)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # The zdack command (cli/): `nix profile install github:zdrng/zdack`, or this flake as an
      # input. The plugin never installs it; this is one way to put it on the PATH.
      packages = forAllSystems (
        pkgs:
        let
          zdack = pkgs.rustPlatform.buildRustPackage {
            pname = "zdack";
            version = (builtins.fromJSON (builtins.readFile ./zdack.json)).version;
            # The crate embeds rules.md and checks its version against zdack.json; its tests compare
            # the template's specs.
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./cli
                ./rules.md
                ./zdack.json
                ./template/crates/server-core/src/spec.rs
                ./template/crates/app-core/src/spec.rs
              ];
            };
            buildAndTestSubdir = "cli";
            cargoLock.lockFile = ./cli/Cargo.lock;
            postUnpack = "cp $sourceRoot/cli/Cargo.lock $sourceRoot/Cargo.lock";
            meta.mainProgram = "zdack";
          };
        in
        {
          inherit zdack;
          default = zdack;
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          inherit (pkgs) lib stdenv;
          # Kani links every proof with CBMC's goto-cc, which preprocesses C by running `gcc`.
          # On macOS `gcc` is Apple's xcrun shim for clang, and inside this shell xcrun searches
          # the Nix SDK, which has no gcc ("error: tool 'gcc' not found"). Provide `gcc` as the
          # shell's own clang, which is what macOS itself does. Linux shells already have gcc.
          gccForKani = pkgs.writeShellScriptBin "gcc" ''exec ${stdenv.cc}/bin/cc "$@"'';
        in
        {
          default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                # Template: scripts/verify.sh (fmt, clippy, tests, docs, bridge).
                rustc
                cargo
                clippy
                rustfmt
                rust-analyzer
                # verify.sh normal mode (supply chain) and --full (mutation testing).
                # Kani is not in nixpkgs (it pins its own nightly Rust and CBMC): install it once per
                # user with `cargo install --locked kani-verifier && cargo kani setup`; this shell
                # supplies the C toolchain it needs (`gccForKani`).
                cargo-deny
                cargo-mutants
                # Runs each mutant's tests and stops at the first failure (.cargo/mutants.toml),
                # so a caught mutant never waits for the slowest check to finish.
                cargo-nextest
                git # cargo-deny fetches the RustSec advisory database with it
                # verify.sh "Core imports nothing": nixpkgs' rustc already ships the standard
                # library for wasm32v1-none and links WebAssembly with `lld`; wasm-tools lists the
                # module's imports and exports.
                lld
                wasm-tools
                # Web shell (apps/web): the bridge as WebAssembly with its TypeScript types, and the
                # TypeScript app. wasm-bindgen-cli must be the exact version of the `wasm-bindgen`
                # crate (`=0.2.130` in crates/bindings/Cargo.toml); bump both together.
                wasm-bindgen-cli_0_2_130
                nodejs_24
                pnpm
                # Browser tests: Playwright's browsers from nixpkgs, so @playwright/test in
                # apps/web/package.json must be this version exactly (playwright-driver.version).
                playwright-driver.browsers
                # scripts/build.py and the plugin's tests (the hooks themselves are the zdack command).
                python3
                # Runs the hook tests on Python 3.9, the minimum the README promises (nixpkgs no
                # longer ships 3.9): `uv run --no-project --python 3.9 python -m unittest ...`.
                uv
                # Lints .github/workflows (CI cannot be run locally).
                actionlint
                gh
              ]
              ++ lib.optionals stdenv.hostPlatform.isDarwin [
                libiconv
                gccForKani
              ];

            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
            PLAYWRIGHT_BROWSERS_PATH = "${pkgs.playwright-driver.browsers}";
            PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD = "1";
            PLAYWRIGHT_VERSION = pkgs.playwright-driver.version;
          };
        }
      );
    };
}
