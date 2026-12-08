{
  pkgs,
  lib,
  rustPlatform,
  pkg-config,
  openssl,
  pam,
  libclang,
  glibc,
  gtk4,
  libadwaita,
  glib,
}:
let
  cleanSource = lib.cleanSourceWith {
    src = ../.;
    filter =
      path: _type:
      let
        base = baseNameOf path;
      in
      !(builtins.elem base [
        ".git"
        "target"
        "node_modules"
        "dist"
        "result"
        "tests"
        "docs"
        ".github"
        "TODO.md"
        "README.md"
      ])
      && !(lib.hasPrefix "result-" base);
  };
in
rustPlatform.buildRustPackage {
  pname = "nix-web-gui-terminald";
  version = "0.1.0";
  src = cleanSource;

  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes = {
      "nix-settings-gui-0.1.0" = "sha256-sx/9TIqdp4U/9ioECBB/mK3nWoVOlr0JZ8zfsuXqpC8=";
    };
  };
  cargoBuildFlags = [
    "-p"
    "nix-web-gui-server"
    "--bin"
    "terminald"
    "--no-default-features"
  ];

  nativeBuildInputs = [
    pkg-config
    rustPlatform.bindgenHook
  ];
  buildInputs = [
    openssl
    pam
    gtk4
    libadwaita
    glib
  ];
  LIBCLANG_PATH = "${lib.getLib libclang}/lib";
  BINDGEN_EXTRA_CLANG_ARGS = "-I${lib.getDev pam}/include -I${glibc.dev}/include";
  doCheck = false;

  meta = with lib; {
    description = "Persistent PTY daemon for nix-web-gui terminals";
    mainProgram = "terminald";
    license = licenses.gpl3Plus;
    platforms = platforms.linux;
  };
}
