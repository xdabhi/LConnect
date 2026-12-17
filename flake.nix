{
  description = "LConnect - Lian Li L-Connect 3 replacement for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        lconnect = pkgs.callPackage ./nix/package.nix { };
        lconnect-headless = pkgs.callPackage ./nix/package.nix { withGui = false; };
        # Rust port (daemon, CLI and the egui app). Use it with
        # services.lconnect.package = lconnect.packages.${system}.lconnect-rs;
        lconnect-rs = pkgs.callPackage ./nix/rust-package.nix { };
        lconnect-rs-headless = pkgs.callPackage ./nix/rust-package.nix { withGui = false; };
        default = lconnect;
      });

      apps = forAll (pkgs: {
        default = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/lconnect-gui"; };
        cli = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/lconnect"; };
        rs = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.lconnect-rs}/bin/lconnect-gui"; };
        rs-cli = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.lconnect-rs}/bin/lconnect"; };
      });

      overlays.default = final: _prev: {
        lconnect = final.callPackage ./nix/package.nix { };
      };

      nixosModules.default = import ./nix/module.nix self;
      nixosModules.lconnect = self.nixosModules.default;

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [
            (pkgs.python3.withPackages (ps: with ps; [ pyusb pycryptodome pillow psutil openrgb-python pyside6 pytest ]))
            pkgs.ffmpeg-headless
            pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt pkgs.pkg-config pkgs.libusb1
          ];
        };
      });
    };
}
