# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
{
  description = "Find out why binaries for Windows, macOS and Linux would not start elsewhere";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs =
    { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      for = lib.genAttrs systems;
    in
    {
      packages = for (system: {
        default = nixpkgs.legacyPackages.${system}.callPackage ./packaging/nix/package.nix { };
      });

      overlays.default = final: _: {
        crossbin = final.callPackage ./packaging/nix/package.nix { };
      };

      # Building the package runs the tests.
      checks = for (system: {
        inherit (self.packages.${system}) default;
      });

      devShells = for (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.default ];
            packages = [
              pkgs.clippy
              pkgs.rustfmt
            ];
          };
        }
      );

      formatter = for (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
