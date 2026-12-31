# `nix-shell --run "cargo run --release"`
#
# winit and wgpu open these libraries by name at runtime, and on NixOS they are not
# on the default search path.
{ pkgs ? import <nixpkgs> { } }:
let
  libs = pkgs.lib.makeLibraryPath (with pkgs; [ vulkan-loader wayland libxkbcommon libGL ]);
in
pkgs.mkShell {
  shellHook = ''
    export LD_LIBRARY_PATH=${libs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
  '';
}
