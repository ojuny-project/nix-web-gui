# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=family rev=abcdef1234567890abcdef1234567890abcdef12 backendVersion=1

{ inputs, ... }:
{
  flake.modules.nixos.server-family = {
    imports = [
      (inputs.ojuny-server-modules.lib.mkFamily {
        name = "family";
        optionPath = "family";
        instance = null;
      })
    ];

    config = {
      ojuny.family.one.enable = false;
      ojuny.family.two.enable = false;
    };
  };
}
