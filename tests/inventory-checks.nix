{
  self,
  pkgs,
  lib,
  nixpkgs,
  system,
}:
let
  pkgDefault = self.packages.${system}.default;
  pkgNamed = self.packages.${system}.nix-web-gui;
  pkgMinimal = self.packages.${system}.nix-web-gui-minimal;
  frontendDefault = pkgs.callPackage ../nix/frontend.nix { withOjunyWidgets = true; };
  frontendMinimal = pkgs.callPackage ../nix/frontend.nix { withOjunyWidgets = false; };
  devShell = self.devShells.${system}.default;
  container = self.packages.${system}.container;

  check =
    name: condition:
    if condition then
      pkgs.runCommand "inventory-${name}" { } "touch $out"
    else
      throw "inventory check ${name} failed";

  hasTool = prefix: lib.any (pkg: lib.hasPrefix prefix pkg.name) devShell.nativeBuildInputs;
  hasBuildInput = prefix: lib.any (pkg: lib.hasPrefix prefix pkg.name) devShell.buildInputs;
  hasStorePath = path: lib.hasPrefix "/nix/store/" path;

  moduleConfigWith =
    module:
    (nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        module
        { services.nix-web-gui.enable = true; }
      ];
    }).config;

  projectionConfigDefault = moduleConfigWith self.nixosModules.default;
  projectionConfigAlias = moduleConfigWith self.nixosModules.nix-web-gui;

  sameService =
    left: right:
    left.services.nix-web-gui.enable == right.services.nix-web-gui.enable
    && left.services.nix-web-gui.pamService == right.services.nix-web-gui.pamService
    && left.services.nix-web-gui.theme == right.services.nix-web-gui.theme
    && left.services.nix-web-gui.package.drvPath == right.services.nix-web-gui.package.drvPath
    &&
      left.systemd.services.nix-web-gui.serviceConfig.ExecStart
      == right.systemd.services.nix-web-gui.serviceConfig.ExecStart;

  hydraNames = lib.sort (a: b: a < b) (builtins.attrNames self.hydraJobs.x86_64-linux);
  hydraCheckNames = [
    "boundaries"
    "default"
    "minimal"
    "minimal-flag"
    "minimal-renderer"
    "nixos-test-auth"
    "parity"
    "ui-smoke"
    "ui-smoke-editor"
  ];

  wrapperCheck =
    name: tools:
    pkgs.runCommand "inventory-${name}" { } ''
      wrapper=${pkgDefault}/bin/nix-web-gui
      for tool in ${lib.concatMapStringsSep " " (tool: "${tool}") tools}; do
        grep -Fq "$tool" "$wrapper" || {
          echo "the wrapper PATH is missing $tool" >&2
          exit 1
        }
      done
      touch $out
    '';

  containerTools = [
    pkgs.skopeo
    pkgs.jq
  ];
in
{
  # INVENTORY: flake.1.1
  flake-1-1 = check "flake-1-1" (
    pkgDefault.pname == "nix-web-gui"
    && pkgDefault.version == "0.1.0"
    && pkgNamed.pname == "nix-web-gui"
    && pkgNamed.version == "0.1.0"
  );

  # INVENTORY: flake.1.2
  flake-1-2 = pkgs.runCommand "inventory-flake-1-2" { } ''
    test -x ${pkgDefault}/bin/nix-web-gui
    test -f ${pkgDefault}/share/nix-web-gui/dist/index.html
    touch $out
  '';

  # INVENTORY: flake.1.3
  flake-1-3 = check "flake-1-3" (
    lib.elem "-p" pkgDefault.cargoBuildFlags
    && lib.elem "nix-web-gui-server" pkgDefault.cargoBuildFlags
    && !(lib.elem "--no-default-features" pkgDefault.cargoBuildFlags)
  );

  # INVENTORY: flake.2.1
  flake-2-1 = check "flake-2-1" (
    pkgMinimal.pname == "nix-web-gui-minimal" && pkgMinimal.version == "0.1.0"
  );

  # INVENTORY: flake.2.2
  flake-2-2 = check "flake-2-2" (
    pkgMinimal.cargoBuildFlags == [
      "-p"
      "nix-web-gui-server"
      "--no-default-features"
      "--features"
      "pam"
    ]
  );

  # INVENTORY: flake.2.3
  flake-2-3 = check "flake-2-3" (frontendMinimal.VITE_OJUNY_WIDGETS == "0");

  # INVENTORY: flake.3.1
  flake-3-1 = pkgs.runCommand "inventory-flake-3-1" { } ''
    test -d ${pkgDefault}/share/nix-web-gui/dist
    test -f ${pkgDefault}/share/nix-web-gui/dist/index.html
    touch $out
  '';

  # INVENTORY: flake.3.2
  flake-3-2 = pkgs.runCommand "inventory-flake-3-2" { } ''
    dist=${pkgDefault}/share/nix-web-gui/dist
    test -f "$dist/index.html"
    test -n "$(find "$dist" -name '*.js' -type f -print -quit)"
    touch $out
  '';

  # INVENTORY: flake.3.3
  flake-3-3 = pkgs.runCommand "inventory-flake-3-3" { } ''
    dist=${pkgDefault}/share/nix-web-gui/dist
    resolved=$(readlink -f "$dist")
    case "$resolved" in
      ${pkgDefault}/share/nix-web-gui/dist*) ;;
      *)
        echo "frontend dist resolved outside the package output: $resolved" >&2
        exit 1
        ;;
    esac
    test -r "$resolved/index.html"
    touch $out
  '';

  # INVENTORY: flake.3.4
  flake-3-4 = check "flake-3-4" (
    frontendDefault.VITE_OJUNY_WIDGETS == "1" && frontendMinimal.VITE_OJUNY_WIDGETS == "0"
  );

  # INVENTORY: flake.4.1
  flake-4-1 = check "flake-4-1" (
    lib.hasSuffix "/bin/nix-web-gui" self.apps.${system}.default.program
    && !(lib.hasSuffix "/bin/nix-web-gui-demo" self.apps.${system}.default.program)
  );

  # INVENTORY: flake.4.2
  flake-4-2 = check "flake-4-2" (
    lib.hasSuffix "/bin/nix-web-gui-demo" self.apps.${system}.demo.program
  );

  # INVENTORY: flake.5.6
  flake-5-6 =
    let
      x86Names = builtins.attrNames self.checks.x86_64-linux;
      armNames = builtins.attrNames self.checks.aarch64-linux;
      onlyX86 = [
        "ui-smoke"
        "ui-smoke-editor"
        "nixos-test-auth"
        "hydra-jobs"
      ];
    in
    check "flake-5-6" (
      lib.all (name: lib.elem name x86Names) onlyX86 && lib.all (name: !(lib.elem name armNames)) onlyX86
    );

  # INVENTORY: flake.6.1
  flake-6-1 = check "flake-6-1" (
    hasTool "cargo-"
    && hasTool "rustc-"
    && hasTool "rustfmt-"
    && hasTool "clippy-"
    && hasTool "rust-analyzer-"
  );

  # INVENTORY: flake.6.2
  flake-6-2 = check "flake-6-2" (
    hasTool "nodejs-"
    && hasTool "nix-"
    && hasTool "nixd-"
    && hasTool "nixfmt-"
    && hasTool "git-"
    && hasTool "curl-"
    && hasTool "mold-"
  );

  # INVENTORY: flake.6.3
  flake-6-3 = check "flake-6-3" (
    hasBuildInput "linux-pam-"
    && hasBuildInput "openssl-"
    && hasBuildInput "gtk4-"
    && hasBuildInput "libadwaita-"
    && hasBuildInput "glib-"
  );

  # INVENTORY: flake.6.4
  flake-6-4 = check "flake-6-4" (
    hasStorePath devShell.RUST_SRC_PATH
    && lib.hasSuffix "/lib" devShell.LIBCLANG_PATH
    && lib.hasInfix "-I" devShell.BINDGEN_EXTRA_CLANG_ARGS
    && lib.hasInfix "linux-pam" devShell.BINDGEN_EXTRA_CLANG_ARGS
    && lib.hasInfix "glibc" devShell.BINDGEN_EXTRA_CLANG_ARGS
  );

  # INVENTORY: flake.7.1
  flake-7-1 = check "flake-7-1" (sameService projectionConfigDefault projectionConfigAlias);

  # INVENTORY: flake.7.2
  flake-7-2 = check "flake-7-2" (
    let
      names = builtins.attrNames self.nixosModules;
    in
    lib.elem "ojuny-theme" names && lib.elem "default" names && lib.elem "nix-web-gui" names
  );

  # INVENTORY: flake.7.3
  flake-7-3 = check "flake-7-3" (
    let
      config =
        (nixpkgs.lib.nixosSystem {
          system = "x86_64-linux";
          modules = [ self.nixosModules.default ];
        }).config;
    in
    config.services.nix-web-gui.pamService == "nix-web-gui"
  );

  # INVENTORY: flake.7.4
  flake-7-4 =
    let
      moduleNames = builtins.attrNames self.nixosModules;
      packageNames = builtins.attrNames self.packages;
      systemNames = [
        "aarch64-linux"
        "x86_64-linux"
      ];
    in
    check "flake-7-4" (
      lib.sort (a: b: a < b) moduleNames == [
        "default"
        "nix-web-gui"
        "ojuny-theme"
      ]
      && lib.sort (a: b: a < b) packageNames == systemNames
    );

  # INVENTORY: flake.8.1
  flake-8-1 =
    pkgs.runCommand "inventory-flake-8-1"
      {
        nativeBuildInputs = containerTools;
      }
      ''
        export TMPDIR="$PWD"
        export HOME="$PWD"
        test "${container.imageName}" = "nix-web-gui"
        test "${container.imageTag}" = "latest"
        tar -xOf ${container} manifest.json | jq -r '.[0].RepoTags[0]' > repotag
        echo "repotag=$(cat repotag)" >&2
        test "$(cut -d: -f1 repotag)" = "nix-web-gui"
        test "$(cut -d: -f2 repotag)" = "latest"
        touch $out
      '';

  # INVENTORY: flake.8.2
  flake-8-2 =
    pkgs.runCommand "inventory-flake-8-2"
      {
        nativeBuildInputs = containerTools;
      }
      ''
        export TMPDIR="$PWD"
        export HOME="$PWD"
        skopeo --insecure-policy --tmpdir "$PWD" inspect --config "docker-archive:${container}" | jq -r '.config.Cmd[]' > actual
        printf '%s\n' \
          "${pkgDefault}/bin/nix-web-gui" \
          "serve" \
          "--listen" \
          "0.0.0.0:8787" \
          "--static-dir" \
          "${pkgDefault}/share/nix-web-gui/dist" > expected
        diff -u expected actual
        touch $out
      '';

  # INVENTORY: flake.8.3
  flake-8-3 =
    pkgs.runCommand "inventory-flake-8-3"
      {
        nativeBuildInputs = containerTools;
      }
      ''
        export TMPDIR="$PWD"
        export HOME="$PWD"
        test "$(skopeo --insecure-policy --tmpdir "$PWD" inspect --config "docker-archive:${container}" | jq -r '.config.ExposedPorts | keys[]')" = "8787/tcp"
        touch $out
      '';

  # INVENTORY: flake.8.4
  flake-8-4 =
    pkgs.runCommand "inventory-flake-8-4"
      {
        nativeBuildInputs = containerTools;
      }
      ''
        export TMPDIR="$PWD"
        export HOME="$PWD"
        skopeo --insecure-policy --tmpdir "$PWD" copy "docker-archive:${container}" "oci:$PWD/image:latest"
        mkdir archive
        tar -xf ${container} -C archive
        find archive -name 'layer.tar' -exec tar -tf {} \; | sed -e 's#^\./##' -e 's#^/##' > contents
        grep -qx 'etc/passwd' contents
        grep -qx 'etc/ssl/certs/ca-bundle.crt' contents
        grep -Eq '^nix/store/[a-z0-9]+-nix-web-gui-0\.1\.0/bin/nix-web-gui$' contents
        touch $out
      '';

  # INVENTORY: flake.8.5
  flake-8-5 =
    pkgs.runCommand "inventory-flake-8-5"
      {
        nativeBuildInputs = containerTools;
      }
      ''
        export TMPDIR="$PWD"
        export HOME="$PWD"
        skopeo --insecure-policy --tmpdir "$PWD" inspect --config "docker-archive:${container}" | jq -r '.config.Env[]' > env
        skopeo --insecure-policy --tmpdir "$PWD" inspect --config "docker-archive:${container}" | jq -r '.config.WorkingDir' > workdir
        grep -Fx 'SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt' env
        test "$(cat workdir)" = "/"
        touch $out
      '';

  # INVENTORY: flake.9.1
  flake-9-1 = wrapperCheck "flake-9-1" [
    pkgs.nix
    pkgs.nixd
    pkgs.nixfmt
    pkgs.git
    pkgs.curl
    pkgs.openssl
  ];

  # INVENTORY: flake.9.2
  flake-9-2 = wrapperCheck "flake-9-2" [
    pkgs.libxcrypt
    pkgs.sbctl
    pkgs.systemd
    pkgs.wlr-randr
  ];

  # INVENTORY: flake.12.4
  flake-12-4 = pkgs.runCommand "inventory-flake-12-4" { } ''
    grep -Fq 'e5ed47a48d311747cada08184e16997024c6a1f5' ${self}/Cargo.lock
    grep -Fq 'nix-settings-gui-0.1.0' ${self}/nix/package.nix
    ! grep -Eq 'vendor/nix-settings-gui|path = "\.\./nix-settings-gui"' ${self}/nix/package.nix
    test -x ${pkgDefault}/bin/nix-web-gui
    touch $out
  '';

  # INVENTORY: flake.14.1
  flake-14-1 = check "flake-14-1" (
    builtins.attrNames self.hydraJobs == [ "x86_64-linux" ]
    &&
      hydraNames == [
        "checks"
        "full"
      ]
  );

  # INVENTORY: flake.14.2
  flake-14-2 =
    let
      hydra = self.hydraJobs.x86_64-linux;
    in
    check "flake-14-2" (
      hydra ? full
      && lib.isDerivation hydra.full
      && lib.any (package: package.drvPath == hydra.checks.default.drvPath) hydra.full.paths
      && !(hydra.checks ? hydra-jobs)
      && lib.all (name: builtins.hasAttr name hydra.checks) hydraCheckNames
    );
}
