{
  description = "Silt — self-hostable workspace for coding with agents (ADR 0222)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      rev = self.shortRev or self.dirtyShortRev or "dirty";

      mkSilt =
        pkgs:
        let
          rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = rustToolchain;
            rustc = rustToolchain;
          };
        in
        pkgs.callPackage ./packaging/nix/package.nix {
          inherit rustPlatform rev;
          src = self;
        };
    in
    {
      overlays.default = final: prev: {
        silt = mkSilt (prev.extend rust-overlay.overlays.default);
      };

      packages = forAllSystems (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ rust-overlay.overlays.default ];
          };
          silt = mkSilt pkgs;
        in
        {
          inherit silt;
          default = silt;
        }
      );

      nixosModules = {
        silt-daemon = import ./packaging/nix/daemon-module.nix;
        silt-server = import ./packaging/nix/server-module.nix;
        default = {
          imports = [
            ./packaging/nix/daemon-module.nix
            ./packaging/nix/server-module.nix
          ];
        };
      };
    };
}
