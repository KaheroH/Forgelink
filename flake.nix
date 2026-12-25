{
  description = "Forgelink - Connect git forges to external tools";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        overlays = [ (import rust-overlay) ];
        pkgs = import nixpkgs {
          inherit system overlays;
        };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" ];
        };

        buildInputs = with pkgs; [
          openssl
          libgit2
          libssh2
          zlib
          wayland
          libxkbcommon
          libGL
          vulkan-loader
          libX11
          libXcursor
          libXi
          libXrandr
        ];

        nativeBuildInputs = with pkgs; [
          rustToolchain
          pkg-config
          cmake
        ];
      in
      {
        devShells.default = pkgs.mkShell {
          inherit buildInputs nativeBuildInputs;

          # Environment variables for openssl-sys and libgit2-sys
          OPENSSL_DIR = "${pkgs.openssl.dev}";
          OPENSSL_LIB_DIR = "${pkgs.openssl.out}/lib";
          OPENSSL_INCLUDE_DIR = "${pkgs.openssl.dev}/include";
          LIBGIT2_SYS_USE_PKG_CONFIG = "1";
          LIBSSH2_SYS_USE_PKG_CONFIG = "1";
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath buildInputs;

          shellHook = ''
            echo "Forgelink development shell"
            echo "Rust: $(rustc --version)"
            echo ""
            echo "Run 'cargo build' to build the project"
          '';
        };

        # One package per workspace crate. `packages.default` is the app you actually use –
        # point it at `mine` once yours is ready, and `nix run`/home-manager follow along.
        packages =
          let
            mkCrate = { crate, bin, description }: pkgs.rustPlatform.buildRustPackage {
              pname = bin;
              version = "0.1.0";
              src = ./.;
              cargoLock = {
    lockFile = ./Cargo.lock;
    # Git dependencies need a fixed-output hash; bump one when Cargo.lock moves to a new commit.
    outputHashes = {
      "flowmap-0.1.0" = "sha256-yGT37NCrU6w8lsOa79oFD5aTc/X92H/zaTU7/4xWrBA=";
      "palette-0.1.0" = "sha256-uO1kj/tAoDPqA3o95oNSUGsrIewidubhwvMMPlNp0Ng=";
      "tend-0.1.0" = "sha256-csLr0MCCUuLSQC4EVTEDv6xUombjSpMS5rKU7sJFxgU=";
    };
  };
              cargoBuildFlags = [ "-p" crate ];
              cargoTestFlags = [ "-p" crate ];

              inherit buildInputs nativeBuildInputs;

              OPENSSL_DIR = "${pkgs.openssl.dev}";
              OPENSSL_LIB_DIR = "${pkgs.openssl.out}/lib";
              OPENSSL_INCLUDE_DIR = "${pkgs.openssl.dev}/include";
              LIBGIT2_SYS_USE_PKG_CONFIG = "1";
              LIBSSH2_SYS_USE_PKG_CONFIG = "1";
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath buildInputs;

              meta = with pkgs.lib; {
                inherit description;
                homepage = "https://github.com/KaheroH/forgelink";
                license = licenses.mit;
                mainProgram = bin;
              };
            };
          in
          rec {
            reference = mkCrate {
              crate = "forgelink-reference";
              bin = "forgelink";
              description = "Forge issues and MRs as tasks, with Taskwarrior/Timewarrior tracking";
            };
            mine = mkCrate {
              crate = "mine";
              bin = "mine";
              description = "My own forgelink";
            };
            life = mkCrate {
              crate = "life";
              bin = "life";
              description = "Game of Life kata and windowing experiments";
            };
            default = reference;
          };
      }
    );
}
