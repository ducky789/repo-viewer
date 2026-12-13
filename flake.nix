{
  description = "Serve the Git repository of the current directory over HTTP";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        repo-viewer = pkgs.callPackage ./nix/package.nix { };
        default = repo-viewer;
      });

      overlays.default = final: _prev: {
        repo-viewer = final.callPackage ./nix/package.nix { };
      };

      nixosModules = rec {
        repo-viewer = import ./nix/module.nix self;
        default = repo-viewer;
      };

      checks = forAllSystems (pkgs: {
        package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        module = pkgs.testers.runNixOSTest (import ./nix/test.nix self);
      });

      devShells = forAllSystems (
        pkgs:
        let
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ package ];
            packages = with pkgs; [
              cargo-insta
              clippy
              rustfmt
              package.ruby
            ];
            # GitHub Linguist for `cargo run` and `cargo test`.
            GEM_PATH = package.gemPath;
          };
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
