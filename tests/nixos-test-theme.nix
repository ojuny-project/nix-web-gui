{
  self,
  pkgs,
  system,
}:
let
  lib = pkgs.lib;
  configuration = pkgs.nixos {
    imports = [ self.nixosModules.default ];

    options.stylix.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
    };
    options.stylix.base16Scheme = lib.mkOption {
      type = lib.types.str;
      default = "";
    };

    config = {
      system.stateVersion = "26.05";

      services.nix-web-gui.enable = true;
      services.nix-web-gui.package = self.packages.${system}.default;

      stylix.enable = true;
      stylix.base16Scheme = "${pkgs.base16-schemes}/share/themes/tokyo-night-storm.yaml";
    };
  };
in
pkgs.runCommand "check-stylix-theme" { } ''
  test ${lib.escapeShellArg (lib.removeSuffix "\n" configuration.config.environment.etc."nix-web-gui/theme".text)} = ${lib.escapeShellArg "tokyo-night-storm"}
  touch $out
''
