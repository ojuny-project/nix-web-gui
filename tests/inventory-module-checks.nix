{
  self,
  pkgs,
  lib,
  nixpkgs,
}:
let
  nixosModule = import ../modules/nixos.nix self;
  themeModule = import ../modules/ojuny-theme.nix;

  mkConfig =
    modules:
    (nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      inherit modules;
    }).config;

  enabled =
    extra:
    mkConfig (
      [
        nixosModule
        { services.nix-web-gui.enable = true; }
      ]
      ++ extra
    );

  ojunyOptions =
    { lib, ... }:
    {
      options.ojuny.style.palette = lib.mkOption {
        type = lib.types.str;
        default = "everforest-dark-hard";
      };
      options.ojuny.accessibility.highContrast = lib.mkOption {
        type = lib.types.bool;
        default = false;
      };
      options.ojuny.accessibility.highContrastPalette = lib.mkOption {
        type = lib.types.str;
        default = "everforest-dark-hard";
      };
    };

  paletteOnly =
    { lib, ... }:
    {
      options.ojuny.style.palette = lib.mkOption {
        type = lib.types.str;
        default = "everforest-dark-hard";
      };
    };

  overrideModule =
    { pkgs, ... }:
    {
      services.nix-web-gui.package = pkgs.runCommand "nwg-override" { } ''
        mkdir -p $out/bin $out/share/nix-web-gui/dist
        touch $out/bin/nix-web-gui $out/share/nix-web-gui/dist/index.html
      '';
    };

  check =
    name: condition:
    if condition then
      pkgs.runCommand "inventory-${name}" { } "touch $out"
    else
      throw "inventory check ${name} failed";

  occurrences = needle: text: builtins.length (lib.splitString needle text) - 1;
  plain = value: builtins.unsafeDiscardStringContext (toString value);

  remoteAllowed =
    config:
    let
      cfg = config.services.nix-web-gui;
    in
    cfg.listenAddress == "127.0.0.1"
    || cfg.listenAddress == "::1"
    || (cfg.allowRemote && cfg.allowedGroups != [ ]);

  remoteMessage = "nix-web-gui: set allowRemote and a non-empty allowedGroups list before binding a non-loopback address.";
  remoteMessageInSource = lib.hasInfix remoteMessage (builtins.readFile ../modules/nixos.nix);
in
{
  # INVENTORY: module.1.1
  module-1-1 = check "module-1-1" (!((mkConfig [ nixosModule ]).services.nix-web-gui.enable));

  # INVENTORY: module.1.3
  module-1-3 =
    let
      config = enabled [ ];
    in
    check "module-1-3" (config.environment.etc."nix-web-gui/theme".text == "tokyo-night-storm\n");

  # INVENTORY: module.1.4
  module-1-4 =
    let
      config = mkConfig [ nixosModule ];
    in
    check "module-1-4" (
      !(config.systemd.services ? nix-web-gui) && !(config.environment.etc ? "nix-web-gui/theme")
    );

  # INVENTORY: module.2.1
  module-2-1 = check "module-2-1" ((enabled [ ]).services.nix-web-gui.package.pname == "nix-web-gui");

  # INVENTORY: module.2.2
  module-2-2 = check "module-2-2" (
    (enabled [ { services.nix-web-gui.withOjunyWidgets = false; } ]).services.nix-web-gui.package.pname
    == "nix-web-gui-minimal"
  );

  # INVENTORY: module.2.3
  module-2-3 =
    let
      config = enabled [ overrideModule ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
      pkg = config.services.nix-web-gui.package;
    in
    check "module-2-3" (lib.hasPrefix "${plain pkg}/bin/nix-web-gui" (plain exec));

  # INVENTORY: module.2.4
  module-2-4 =
    let
      config = enabled [ overrideModule ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
      pkg = config.services.nix-web-gui.package;
    in
    check "module-2-4" (lib.hasInfix "--static-dir ${plain pkg}/share/nix-web-gui/dist" (plain exec));

  # INVENTORY: module.3.1
  module-3-1 = check "module-3-1" ((mkConfig [ nixosModule ]).services.nix-web-gui.withOjunyWidgets);

  # INVENTORY: module.3.2
  module-3-2 = check "module-3-2" (
    (enabled [ { services.nix-web-gui.withOjunyWidgets = false; } ]).services.nix-web-gui.package.pname
    == "nix-web-gui-minimal"
  );

  # INVENTORY: module.3.3
  module-3-3 = check "module-3-3" (
    (enabled [ { services.nix-web-gui.withOjunyWidgets = true; } ]).services.nix-web-gui.package.pname
    == "nix-web-gui"
  );

  # INVENTORY: module.4.1
  module-4-1 = check "module-4-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.listenAddress == "127.0.0.1"
  );

  # INVENTORY: module.4.2
  module-4-2 =
    let
      config = enabled [
        {
          services.nix-web-gui.listenAddress = "0.0.0.0";
          services.nix-web-gui.port = 9999;
          services.nix-web-gui.allowRemote = true;
          services.nix-web-gui.allowedGroups = [ "wheel" ];
        }
      ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-4-2" (occurrences "--listen 0.0.0.0:9999" exec == 1);

  # INVENTORY: module.4.3
  module-4-3 =
    let
      config = enabled [ { services.nix-web-gui.listenAddress = "::1"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-4-3" (lib.hasInfix "--listen ::1:8787" exec);

  # INVENTORY: module.5.1
  module-5-1 = check "module-5-1" ((mkConfig [ nixosModule ]).services.nix-web-gui.port == 8787);

  # INVENTORY: module.5.2
  module-5-2 =
    let
      config = enabled [ { services.nix-web-gui.port = 9000; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-5-2" (lib.hasInfix "--listen 127.0.0.1:9000" exec);

  # INVENTORY: module.5.3
  module-5-3 =
    let
      config = enabled [ { services.nix-web-gui.port = 70000; } ];
      rejected = !(builtins.tryEval config.services.nix-web-gui.port).success;
    in
    check "module-5-3" (rejected && !(lib.types.port.check 70000));

  # INVENTORY: module.6.1
  module-6-1 = check "module-6-1" (
    (mkConfig [ nixosModule ]).networking.firewall.allowedTCPPorts == [ ]
  );

  # INVENTORY: module.6.2
  module-6-2 = check "module-6-2" (
    (enabled [ { services.nix-web-gui.openFirewall = true; } ]).networking.firewall.allowedTCPPorts
    == [ ]
  );

  # INVENTORY: module.6.3
  module-6-3 = check "module-6-3" (
    (enabled [
      {
        services.nix-web-gui.openFirewall = true;
        services.nix-web-gui.listenAddress = "0.0.0.0";
        services.nix-web-gui.port = 9999;
        services.nix-web-gui.allowRemote = true;
        services.nix-web-gui.allowedGroups = [ "wheel" ];
      }
    ]).networking.firewall.allowedTCPPorts == [ 9999 ]
  );

  # INVENTORY: module.6.4
  module-6-4 = check "module-6-4" (
    (enabled [
      {
        services.nix-web-gui.openFirewall = true;
        services.nix-web-gui.listenAddress = "::1";
      }
    ]).networking.firewall.allowedTCPPorts == [ 8787 ]
  );

  # INVENTORY: module.7.1
  module-7-1 = check "module-7-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.allowRemote == false
  );

  # INVENTORY: module.7.2
  module-7-2 =
    let
      config = enabled [ { services.nix-web-gui.listenAddress = "0.0.0.0"; } ];
    in
    check "module-7-2" (!(remoteAllowed config) && remoteMessageInSource);

  # INVENTORY: module.7.3
  module-7-3 =
    let
      config = enabled [
        {
          services.nix-web-gui.listenAddress = "0.0.0.0";
          services.nix-web-gui.allowRemote = true;
          services.nix-web-gui.allowedGroups = [ ];
        }
      ];
    in
    check "module-7-3" (!(remoteAllowed config) && remoteMessageInSource);

  # INVENTORY: module.7.4
  module-7-4 =
    let
      config = enabled [
        {
          services.nix-web-gui.listenAddress = "0.0.0.0";
          services.nix-web-gui.allowRemote = true;
          services.nix-web-gui.allowedGroups = [ "wheel" ];
        }
      ];
    in
    check "module-7-4" (remoteAllowed config);

  # INVENTORY: module.8.1
  module-8-1 = check "module-8-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.allowedGroups == [ "wheel" ]
  );

  # INVENTORY: module.8.2
  module-8-2 =
    let
      config = enabled [
        {
          services.nix-web-gui.allowedGroups = [
            "wheel"
            "users"
          ];
        }
      ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-8-2" (
      occurrences "--allowed-group wheel" exec == 1 && occurrences "--allowed-group users" exec == 1
    );

  # INVENTORY: module.8.3
  module-8-3 =
    let
      config = enabled [ { services.nix-web-gui.allowedGroups = [ ]; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-8-3" (!(lib.hasInfix "--allowed-group" exec));

  # INVENTORY: module.8.4
  module-8-4 =
    let
      config = enabled [ { services.nix-web-gui.allowedGroups = [ "wheel admins" ]; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-8-4" (lib.hasInfix "--allowed-group 'wheel admins'" exec);

  # INVENTORY: module.9.1
  module-9-1 = check "module-9-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.pamService == "nix-web-gui"
  );

  # INVENTORY: module.9.2
  module-9-2 =
    let
      config = enabled [ { services.nix-web-gui.pamService = "login"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-9-2" (lib.hasInfix "--pam-service login" exec);

  # INVENTORY: module.9.3
  module-9-3 =
    let
      config = enabled [ { services.nix-web-gui.pamService = "login"; } ];
      text = config.security.pam.services.nix-web-gui.text;
      includes = [
        "auth include system-auth"
        "account include system-auth"
        "password include system-auth"
        "session include system-auth"
      ];
    in
    check "module-9-3" (
      lib.all (line: lib.hasInfix line text) includes && !(lib.hasInfix "include login" text)
    );

  # INVENTORY: module.10.1
  module-10-1 =
    let
      config = enabled [ ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-10-1" (
      config.services.nix-web-gui.flakePath == null && !(lib.hasInfix "--flake" exec)
    );

  # INVENTORY: module.10.2
  module-10-2 =
    let
      config = enabled [ { services.nix-web-gui.flakePath = "/tmp/nixos-configs"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-10-2" (lib.hasInfix "--flake /tmp/nixos-configs" exec);

  # INVENTORY: module.10.3
  module-10-3 =
    let
      config = enabled [ { services.nix-web-gui.flakePath = "/tmp/my flakes/dendrite"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-10-3" (lib.hasInfix "--flake '/tmp/my flakes/dendrite'" exec);

  # INVENTORY: module.11.1
  module-11-1 =
    let
      config = enabled [ ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-11-1" (
      config.services.nix-web-gui.startupPage == null && !(lib.hasInfix "--page" exec)
    );

  # INVENTORY: module.11.2
  module-11-2 =
    let
      config = enabled [ { services.nix-web-gui.startupPage = "Theme"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-11-2" (lib.hasInfix "--page Theme" exec);

  # INVENTORY: module.12.1
  module-12-1 =
    let
      config = mkConfig [
        nixosModule
        paletteOnly
        {
          services.nix-web-gui.enable = true;
          ojuny.style.palette = "everforest-dark-hard";
        }
      ];
    in
    check "module-12-1" (config.services.nix-web-gui.theme == "everforest-dark-hard");

  # INVENTORY: module.12.2
  module-12-2 = check "module-12-2" ((enabled [ ]).services.nix-web-gui.theme == "tokyo-night-storm");

  # INVENTORY: module.12.3
  module-12-3 =
    let
      config = enabled [ { services.nix-web-gui.theme = "everforest-dark-hard"; } ];
    in
    check "module-12-3" (config.environment.etc."nix-web-gui/theme".text == "everforest-dark-hard\n");

  # INVENTORY: module.13.1
  module-13-1 = check "module-13-1" (
    toString (enabled [ ]).services.nix-web-gui.themeFile == "/etc/nix-web-gui/theme"
  );

  # INVENTORY: module.13.2
  module-13-2 =
    let
      config = enabled [ { services.nix-web-gui.themeFile = "/tmp/nwg-theme"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-13-2" (lib.hasInfix "--theme-file /tmp/nwg-theme" exec);

  # INVENTORY: module.13.3
  module-13-3 =
    let
      config = enabled [ { services.nix-web-gui.themeFile = "/tmp/nwg-theme"; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-13-3" (
      config.environment.etc ? "nix-web-gui/theme" && lib.hasInfix "--theme-file /tmp/nwg-theme" exec
    );

  # INVENTORY: module.14.1
  module-14-1 = check "module-14-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.sessionTtlSeconds == 43200
  );

  # INVENTORY: module.14.2
  module-14-2 =
    let
      config = enabled [ { services.nix-web-gui.sessionTtlSeconds = 60; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-14-2" (lib.hasInfix "--session-ttl-secs 60" exec);

  # INVENTORY: module.14.3
  module-14-3 =
    let
      zero = enabled [ { services.nix-web-gui.sessionTtlSeconds = 0; } ];
      negative = enabled [ { services.nix-web-gui.sessionTtlSeconds = -1; } ];
    in
    check "module-14-3" (
      !(builtins.tryEval zero.services.nix-web-gui.sessionTtlSeconds).success
      && !(builtins.tryEval negative.services.nix-web-gui.sessionTtlSeconds).success
      && !(lib.types.ints.positive.check 0)
      && !(lib.types.ints.positive.check (-1))
    );

  # INVENTORY: module.15.1
  module-15-1 = check "module-15-1" (
    (mkConfig [ nixosModule ]).services.nix-web-gui.maxSessions == 16
  );

  # INVENTORY: module.15.2
  module-15-2 =
    let
      config = enabled [ { services.nix-web-gui.maxSessions = 4; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-15-2" (lib.hasInfix "--max-sessions 4" exec);

  # INVENTORY: module.15.3
  module-15-3 =
    let
      zero = enabled [ { services.nix-web-gui.maxSessions = 0; } ];
    in
    check "module-15-3" (
      !(builtins.tryEval zero.services.nix-web-gui.maxSessions).success
      && !(lib.types.ints.positive.check 0)
    );

  # INVENTORY: module.16.1
  module-16-1 =
    let
      config = enabled [ ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-16-1" (
      config.services.nix-web-gui.secureCookie == false && !(lib.hasInfix "--secure-cookie" exec)
    );

  # INVENTORY: module.16.2
  module-16-2 =
    let
      config = enabled [ { services.nix-web-gui.secureCookie = true; } ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-16-2" (occurrences "--secure-cookie" exec == 1);

  # INVENTORY: module.17.1
  module-17-1 =
    let
      service = (enabled [ ]).systemd.services.nix-web-gui.serviceConfig;
    in
    check "module-17-1" (service.User == "root" && service.NoNewPrivileges == false);

  # INVENTORY: module.17.2
  module-17-2 =
    let
      service = (enabled [ ]).systemd.services.nix-web-gui.serviceConfig;
    in
    check "module-17-2" (service.Restart == "on-failure" && service.RestartSec == "2s");

  # INVENTORY: module.17.3
  module-17-3 =
    let
      service = (enabled [ ]).systemd.services.nix-web-gui;
    in
    check "module-17-3" (
      lib.elem "multi-user.target" service.wantedBy && lib.elem "network.target" service.after
    );

  # INVENTORY: module.17.4
  module-17-4 =
    let
      config = enabled [ ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
      pkg = config.services.nix-web-gui.package;
    in
    check "module-17-4" (
      lib.hasInfix "/bin/nix-web-gui serve" exec
      && lib.hasInfix "--listen 127.0.0.1:8787" exec
      && lib.hasInfix "--static-dir ${plain pkg}/share/nix-web-gui/dist" (plain exec)
      && lib.hasInfix "--theme-file /etc/nix-web-gui/theme" exec
      && lib.hasInfix "--pam-service nix-web-gui" exec
    );

  # INVENTORY: module.17.5
  module-17-5 =
    let
      config = enabled [
        {
          services.nix-web-gui.flakePath = "/tmp/f";
          services.nix-web-gui.startupPage = "Theme";
          services.nix-web-gui.secureCookie = true;
          services.nix-web-gui.allowedGroups = [
            "wheel"
            "users"
          ];
        }
      ];
      exec = config.systemd.services.nix-web-gui.serviceConfig.ExecStart;
    in
    check "module-17-5" (
      lib.hasInfix "--flake /tmp/f" exec
      && lib.hasInfix "--session-ttl-secs 43200" exec
      && lib.hasInfix "--max-sessions 16" exec
      && lib.hasInfix "--page Theme" exec
      && lib.hasInfix "--secure-cookie" exec
      && lib.hasInfix "--allowed-group wheel" exec
      && lib.hasInfix "--allowed-group users" exec
      && occurrences "--secure-cookie" exec == 1
    );

  # INVENTORY: module.17.6
  module-17-6 =
    let
      service = (enabled [ ]).systemd.services.nix-web-gui-terminald.serviceConfig;
    in
    check "module-17-6" (
      service.User == "root"
      && service.Restart == "always"
      && service.RestartSec == "2s"
      && service.TimeoutStopSec == "5s"
    );

  # INVENTORY: module.18.1
  module-18-1 =
    let
      config = enabled [ ];
      text = config.security.pam.services.system-auth.text;
    in
    check "module-18-1" (
      config.security.pam.services ? system-auth
      && lib.hasInfix "pam_unix" text
      && !(lib.hasInfix "include system-auth" text)
    );

  # INVENTORY: module.18.2
  module-18-2 =
    let
      text = (enabled [ ]).security.pam.services.nix-web-gui.text;
      includes = [
        "auth include system-auth"
        "account include system-auth"
        "password include system-auth"
        "session include system-auth"
      ];
    in
    check "module-18-2" (lib.all (line: lib.hasInfix line text) includes);

  # INVENTORY: module.18.3
  module-18-3 =
    let
      text = (enabled [ ]).security.pam.services.nix-web-gui.text;
      lines = lib.filter (line: line != "") (lib.splitString "\n" text);
    in
    check "module-18-3" (
      builtins.length lines == 4
      && lib.all (line: lib.hasSuffix "include system-auth" line && !(lib.hasInfix "pam_" line)) lines
    );

  # INVENTORY: module.19.1
  module-19-1 =
    let
      config = enabled [ { services.nix-web-gui.theme = "everforest-dark-hard"; } ];
    in
    check "module-19-1" (config.environment.etc."nix-web-gui/theme".text == "everforest-dark-hard\n");

  # INVENTORY: module.19.2
  module-19-2 =
    let
      config = enabled [ ];
      entry = config.environment.etc."nix-web-gui/theme";
    in
    check "module-19-2" (
      config.environment.etc ? "nix-web-gui/theme"
      && entry.target == "nix-web-gui/theme"
      && lib.hasPrefix "/nix/store/" (toString entry.source)
    );

  # INVENTORY: module.19.3
  module-19-3 =
    let
      first = enabled [ { services.nix-web-gui.theme = "everforest-dark-hard"; } ];
      second = enabled [ { services.nix-web-gui.theme = "tokyo-night-storm"; } ];
      firstText = first.environment.etc."nix-web-gui/theme".text;
      secondText = second.environment.etc."nix-web-gui/theme".text;
    in
    check "module-19-3" (
      firstText == "everforest-dark-hard\n"
      && secondText == "tokyo-night-storm\n"
      && firstText != secondText
    );

  # INVENTORY: module.20.1
  module-20-1 =
    let
      loopback = enabled [
        {
          services.nix-web-gui.listenAddress = "127.0.0.1";
          services.nix-web-gui.allowRemote = false;
        }
      ];
      ipv6 = enabled [
        {
          services.nix-web-gui.listenAddress = "::1";
          services.nix-web-gui.allowRemote = false;
        }
      ];
    in
    check "module-20-1" (remoteAllowed loopback && remoteAllowed ipv6);

  # INVENTORY: module.20.2
  module-20-2 =
    let
      config = enabled [ { services.nix-web-gui.listenAddress = "0.0.0.0"; } ];
    in
    check "module-20-2" (!(remoteAllowed config) && remoteMessageInSource);

  # INVENTORY: module.20.3
  module-20-3 =
    let
      config = enabled [
        {
          services.nix-web-gui.listenAddress = "192.168.1.10";
          services.nix-web-gui.allowRemote = true;
          services.nix-web-gui.allowedGroups = [ ];
        }
      ];
    in
    check "module-20-3" (!(remoteAllowed config) && remoteMessageInSource);

  # INVENTORY: module.20.4
  module-20-4 =
    let
      config = enabled [
        {
          services.nix-web-gui.listenAddress = "192.168.1.10";
          services.nix-web-gui.allowRemote = true;
          services.nix-web-gui.allowedGroups = [ "wheel" ];
        }
      ];
    in
    check "module-20-4" (remoteAllowed config);

  # INVENTORY: module.21.1
  module-21-1 =
    let
      config = mkConfig [
        nixosModule
        themeModule
        ojunyOptions
        { ojuny.style.palette = "everforest-dark-hard"; }
      ];
    in
    check "module-21-1" (config.services.nix-web-gui.theme == "everforest-dark-hard");

  # INVENTORY: module.21.2
  module-21-2 =
    let
      result = themeModule {
        config = {
          services = { };
          ojuny.style.palette = "everforest-dark-hard";
          ojuny.accessibility.highContrast = false;
          ojuny.accessibility.highContrastPalette = "everforest-dark-hard";
        };
        lib = nixpkgs.lib;
      };
    in
    check "module-21-2" (result.config._type == "if" && result.config.condition == false);

  # INVENTORY: module.21.3
  module-21-3 =
    let
      config = mkConfig [
        nixosModule
        themeModule
        ojunyOptions
        {
          services.nix-web-gui.enable = true;
          ojuny.style.palette = "everforest-dark-hard";
          ojuny.accessibility.highContrast = true;
          ojuny.accessibility.highContrastPalette = "tokyo-night-storm";
        }
      ];
    in
    check "module-21-3" (config.services.nix-web-gui.theme == "tokyo-night-storm");

  # INVENTORY: module.21.4
  module-21-4 =
    let
      config = mkConfig [
        nixosModule
        themeModule
        { services.nix-web-gui.enable = true; }
      ];
    in
    check "module-21-4" (config.services.nix-web-gui.theme == "everforest-dark-hard");

  # INVENTORY: module.21.5
  module-21-5 =
    let
      config = mkConfig [
        nixosModule
        themeModule
        ojunyOptions
        {
          ojuny.style.palette = "everforest-dark-hard";
          services.nix-web-gui.theme = "explicit-theme";
        }
      ];
    in
    check "module-21-5" (config.services.nix-web-gui.theme == "explicit-theme");
}
