{
  description = "TFC StreamManager: build shell (Rust, GTK4)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.just
            pkgs.pkg-config
            # gtk4-rs: GTK4 brings glib, pango, cairo, gdk-pixbuf and graphene.
            pkgs.gtk4
            # keyring's secret-service backend (libdbus-sys).
            pkgs.dbus
          ];
        };
      });
    };
}
