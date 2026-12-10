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
      devShells = forAllSystems (
        pkgs:
        let
          inherit (pkgs) lib stdenv;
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
                # Kani is not in this shell: `cargo install --locked kani-verifier && cargo kani setup`.
                cargo-deny
                cargo-mutants
                git # cargo-deny fetches the RustSec advisory database with it
                # Hook engine, its tests and scripts/build.py (the hooks need python3 >= 3.9).
                python3
                gh
              ]
              ++ lib.optionals stdenv.hostPlatform.isDarwin [ libiconv ];

            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          };
        }
      );
    };
}
