# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=miniflux rev=abcdef1234567890abcdef1234567890abcdef12 backendVersion=2

{ inputs, ... }:
{
  flake.modules.nixos.server-miniflux = {
    imports = [
      (inputs.ojuny-server-modules.lib.mkMiniflux {
        name = "miniflux";
        optionPath = "miniflux";
        instance = null;
      })
    ];

    config = {
      # @option widget = "switch"; label = "Enable miniflux"; group = "Service";
      ojuny.miniflux.enable = false;
    };
  };
}
