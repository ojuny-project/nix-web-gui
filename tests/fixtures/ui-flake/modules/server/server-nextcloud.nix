# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=nextcloud rev=abcdef1234567890abcdef1234567890abcdef12 backendVersion=1

{ inputs, ... }:
{
  flake.modules.nixos.server-nextcloud = {
    imports = [
      (inputs.ojuny-server-modules.lib.mkNextcloud {
        name = "nextcloud";
        optionPath = "nextcloud";
        instance = null;
      })
    ];

    config = {
      # @option widget = "switch"; label = "Enable nextcloud"; group = "Service";
      ojuny.nextcloud.enable = true;
    };
  };
}
