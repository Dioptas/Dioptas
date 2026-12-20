{
  description = "Description for the project";

  inputs = {
    flake-parts.url = "github:hercules-ci/flake-parts";
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    nixGL.url = "github:nix-community/nixgl";
    nixGL.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = inputs@{ flake-parts, nixGL, ... }:
  flake-parts.lib.mkFlake { inherit inputs; } 
  {
    imports = [
        # To import an internal flake module: ./other.nix
        # To import an external flake module:
        #   1. Add foo to inputs
        #   2. Add foo as a parameter to the outputs function
        #   3. Add here: foo.flakeModule

      ];
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" "x86_64-darwin" ];
      perSystem = 
      { config, self', inputs', pkgs, system, lib, stdenv, ... }: 
      let 
        dioptas = pkgs.rustPlatform.buildRustPackage (finalAttrs: {
          pname = "dioptas";
          version = "nixtest";
          src = ./.;
          cargoDeps = pkgs.rustPlatform.importCargoLock {
            lockFile = ./Cargo.lock;
            outputHashes = {
              "dioptrin-io-0.4.4" = "sha256-8AAiIPfYPXqvetlMDIfJip2JXgHV1ZiIQRdbSWpGzxE=";
            };
          };

          doCheck = false;
          buildFeatures = [ "custom-protocol" ];
          meta.mainProgram = "dioptas-desktop";

          npmDeps = pkgs.fetchNpmDeps {
            inherit (finalAttrs) src;
            name = "dioptas-npm-deps";
            hash = "sha256-CBUB1XLEmTuzH1RHwrr3XPTtWkEw3Bj2BtdKeymebGs=";
          };

          nativeBuildInputs = with pkgs; [
            cargo-tauri.hook
            npmHooks.npmConfigHook
            wrapGAppsHook4
            cmake
            nodejs_26
            rustc
            cargo
            pkg-config
            git
          ];

          buildInputs = with pkgs; [
            dbus
            glib
            cairo
            libsoup_3
            webkitgtk_4_1
            gtk3
            harfbuzz
          ];

          postInstall = ''
            mkdir -p $out/lib/Dioptas
            cp -r --no-preserve=mode src-tauri/resources/dioptas $out/lib/Dioptas/
          '';

          preFixup = ''
            gappsWrapperArgs+=(
              --set-default GDK_BACKEND x11
            )
            '';
        });
      in
      {
        # Per-system attributes can be defined here. The self' and inputs'
        # module parameters provide easy access to attributes of the same
        # system.
        packages.default = dioptas;

        devShells.default = pkgs.mkShell {

          nativeBuildInputs = with pkgs; [
            cmake
            nodejs_26
            rustc
            cargo
            pkg-config
            git
          ];

          buildInputs = with pkgs; [
            dbus
            glib
            cairo
            libsoup_3
            webkitgtk_4_1
            gtk3
            harfbuzz
          ];
        };
      };
      flake = {
        # The usual flake attributes can be defined here, including system-
        # agnostic ones like nixosModule and system-enumerating ones, although
        # those are more easily expressed in perSystem.

      };
    };
  }
