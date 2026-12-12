{
  description = "nix-web-gui VM tests CI target";

  inputs.target.url = "path:../..";
  inputs.nixpkgs.follows = "target/nixpkgs";

  outputs =
    { self, target, nixpkgs }:
    let
      # x86_64 only: the VM tests boot the x86_64 package and the secureboot
      # test uses EFI boot. aarch64 waits for the builder.
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      lib = pkgs.lib;
      vmTests = {
        nixos-test-auth = import ../../tests/nixos-test-auth.nix {
          self = target;
          inherit pkgs system;
        };
        nixos-test-auth-config = import ../../tests/nixos-test-auth-config.nix {
          self = target;
          inherit pkgs system;
        };
        nixos-test-secureboot = import ../../tests/nixos-test-secureboot.nix {
          self = target;
          inherit pkgs system;
        };
      };
    in
    {
      hydraJobs.x86_64-linux.full = pkgs.linkFarm "nix-web-gui-vmTests-full-x86_64-linux" (
        lib.mapAttrsToList (name: path: { inherit name path; }) vmTests
      );
    };
}
