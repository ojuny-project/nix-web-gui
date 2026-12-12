{
  description = "nix-web-gui checks CI target";

  inputs.target.url = "path:../..";
  inputs.nixpkgs.follows = "target/nixpkgs";

  outputs =
    { self, target, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      mkFull =
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          lib = pkgs.lib;
          checks =
            target.checks.${system}
            // import ../../tests/inventory-checks.nix {
              self = target;
              inherit pkgs lib nixpkgs system;
            }
            // import ../../tests/inventory-module-checks.nix {
              self = target;
              inherit pkgs lib nixpkgs;
            }
            // lib.optionalAttrs (system == "x86_64-linux") {
              nixos-test-theme = import ../../tests/nixos-test-theme.nix {
                self = target;
                inherit pkgs system;
              };
            };
        in
        pkgs.linkFarm "nix-web-gui-checks-full-${system}" (
          lib.mapAttrsToList (name: check: { inherit name; path = check; }) checks
        );
    in
    {
      hydraJobs = builtins.listToAttrs (
        map (system: {
          name = system;
          value = { full = mkFull system; };
        }) systems
      );
    };
}
