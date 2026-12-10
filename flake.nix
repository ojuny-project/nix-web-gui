{
  description = "nix-web-gui: a web settings GUI over the nix-settings-gui engine";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    terminald-source = {
      url = "github:ojuny-project/nix-web-gui/6e26c4f87565ee21a45ee4608e942f53b2e71e62";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      terminald-source,
    }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
      system:
      let
        pkgs = import nixpkgs { inherit system; };
        lib = pkgs.lib;

        frontend = pkgs.callPackage ./nix/frontend.nix { };

        launchers = import ./nix/apps.nix {
          inherit pkgs;
          package = self.packages.${system}.default;
        };

        mkPackage =
          {
            withOjunyWidgets ? true,
            pname ? "nix-web-gui",
          }:
          pkgs.callPackage ./nix/package.nix {
            inherit pname withOjunyWidgets;
            frontend = pkgs.callPackage ./nix/frontend.nix { inherit withOjunyWidgets; };
          };
      in
      {
        packages = {
          default = mkPackage { };
          nix-web-gui = mkPackage { };
          nix-web-gui-minimal = mkPackage {
            withOjunyWidgets = false;
            pname = "nix-web-gui-minimal";
          };
          terminald = pkgs.callPackage "${terminald-source}/nix/terminald.nix" { };
          container = import ./nix/container.nix {
            inherit pkgs;
            package = self.packages.${system}.default;
          };
        };

        apps.default = {
          type = "app";
          program = "${launchers.production}/bin/nix-web-gui";
        };

        apps.demo = {
          type = "app";
          program = "${launchers.demo}/bin/nix-web-gui-demo";
        };

        checks = {
          # INVENTORY: flake.5.1
          default = self.packages.${system}.default;
          minimal = self.packages.${system}.nix-web-gui-minimal;
          terminald = self.packages.${system}.terminald;
          terminald-proxy = pkgs.runCommand "check-terminald-proxy" { } ''
            ${self.packages.${system}.default}/bin/nix-web-gui serve --help > help.txt
            grep -q -- "--terminald-socket" help.txt
            test -x ${self.packages.${system}.terminald}/bin/terminald
            touch $out
          '';
          # INVENTORY: flake.5.2
          boundaries = pkgs.runCommand "check-boundaries" { } ''
            cd ${self}
            ${pkgs.bash}/bin/bash tests/check-boundaries.sh
            touch $out
          '';
          # INVENTORY: checks.3.1
          # INVENTORY: flake.5.3
          minimal-flag = pkgs.runCommand "check-minimal-flag" { } ''
            grep -Rq "This Ojuny widget is not available in the minimal build." \
              ${self.packages.${system}.nix-web-gui-minimal}/share/nix-web-gui/dist
            touch $out
          '';
          # INVENTORY: checks.3.2
          # INVENTORY: checks.3.3
          # INVENTORY: flake.5.4
          # INVENTORY: checks.3.4
          # INVENTORY: checks.3.5
          # INVENTORY: checks.3.6
          minimal-renderer = pkgs.runCommand "check-minimal-renderer" { } ''
            default_dist=${self.packages.${system}.default}/share/nix-web-gui/dist
            dist=${self.packages.${system}.nix-web-gui-minimal}/share/nix-web-gui/dist
            grep -Rq "Variable name is required" "$default_dist" \
              || { echo "the default build no longer contains the Docker editor" >&2; exit 1; }
            grep -Rq "Cannot read plugin schema" "$default_dist" \
              || { echo "the default build no longer contains the plugin editor" >&2; exit 1; }
            if grep -Rq "Variable name is required" "$dist"; then
              echo "the Docker environment editor shipped in the minimal build" >&2
              exit 1
            fi
            if grep -Rq "Cannot read plugin schema" "$dist"; then
              echo "the plugin settings editor shipped in the minimal build" >&2
              exit 1
            fi
            touch $out
          '';
          # INVENTORY: flake.5.5
          parity = pkgs.runCommand "check-parity" { } ''
            cd ${self}
            ${pkgs.bash}/bin/bash tests/check-parity.sh .
            touch $out
          '';
        }
        // (import ./tests/inventory-checks.nix {
          inherit
            self
            pkgs
            lib
            nixpkgs
            system
            ;
        })
        // (import ./tests/inventory-module-checks.nix {
          inherit
            self
            pkgs
            lib
            nixpkgs
            ;
        })
        // lib.optionalAttrs (system == "x86_64-linux") {
          nixos-test-auth = import ./tests/nixos-test-auth.nix {
            inherit self pkgs system;
          };
          nixos-test-auth-config = import ./tests/nixos-test-auth-config.nix {
            inherit self pkgs system;
          };
          nixos-test-theme = import ./tests/nixos-test-theme.nix {
            inherit self pkgs system;
          };
          nixos-test-secureboot = import ./tests/nixos-test-secureboot.nix {
            inherit self pkgs system;
          };
          ui-smoke =
            pkgs.runCommand "check-ui-smoke"
              {
                nativeBuildInputs = [ pkgs.curl ];
                FONTCONFIG_FILE = "${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}";
              }
              ''
                ${pkgs.bash}/bin/bash ${self}/tests/ui-check.sh \
                  ${self.packages.${system}.default} \
                  ${pkgs.chromium} \
                  ${pkgs.nodejs} \
                  ${self}/tests/fixtures/ui-flake \
                  ${self}/tests/ui-smoke.mjs
                touch $out
              '';
          ui-smoke-editor =
            pkgs.runCommand "check-ui-smoke-editor"
              {
                nativeBuildInputs = [ pkgs.curl ];
                FONTCONFIG_FILE = "${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}";
              }
              ''
                ${pkgs.bash}/bin/bash ${self}/tests/ui-check.sh \
                  ${self.packages.${system}.default} \
                  ${pkgs.chromium} \
                  ${pkgs.nodejs} \
                  ${self}/tests/fixtures/ui-flake \
                  ${self}/tests/ui-smoke-editor.mjs
                touch $out
              '';
          hydra-jobs =
            assert self.hydraJobs ? x86_64-linux;
            assert self.hydraJobs.x86_64-linux ? full;
            pkgs.runCommand "check-hydra-jobs" { } ''
              touch $out
            '';
        };

        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
            nodejs
            pkg-config
            nix
            nixd
            nixfmt
            git
            curl
            mold
          ];

          buildInputs = with pkgs; [
            pam
            openssl
            llvmPackages.libclang
            gtk4
            libadwaita
            glib
          ];

          nativeBuildInputs = [ pkgs.rustPlatform.bindgenHook ];
          RUST_SRC_PATH = pkgs.rustPlatform.rustLibSrc;
          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
          BINDGEN_EXTRA_CLANG_ARGS = "-I${pkgs.lib.getDev pkgs.pam}/include -I${pkgs.glibc.dev}/include";
        };
      }
      // lib.optionalAttrs (system == "x86_64-linux") {
        hydraJobs =
          let
            packageOutputs = lib.filterAttrs (_: lib.isDerivation) self.packages.${system};
            systemOutputs = lib.filterAttrs (
              _: config:
              let
                toplevel = config.config.system.build.toplevel or null;
              in
              toplevel != null && toplevel.system == "x86_64-linux"
            ) (self.nixosConfigurations or { });
            outputs = lib.mapAttrsToList (name: path: { inherit name path; }) (packageOutputs // systemOutputs);
          in
          packageOutputs
          // lib.mapAttrs' (
            name: config: lib.nameValuePair "system-${name}" config.config.system.build.toplevel
          ) systemOutputs
          // {
            full = (pkgs.linkFarm "nix-web-gui-full" outputs) // {
              paths = builtins.map (output: output.path) outputs;
            };
            checks = builtins.removeAttrs self.checks.${system} [ "hydra-jobs" ];
          };
      }
    )
    // {
      nixosModules.default = import ./modules/nixos.nix self;
      nixosModules.nix-web-gui = import ./modules/nixos.nix self;
      nixosModules.ojuny-theme = import ./modules/ojuny-theme.nix;
    };
}
