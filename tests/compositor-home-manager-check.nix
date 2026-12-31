let
  lock = builtins.fromJSON (builtins.readFile ../devenv.lock);
  pkgs = import (builtins.fetchTree lock.nodes.nixpkgs.locked) { };
  desktopPkgs = import (builtins.fetchTree lock.nodes.desktop-nixpkgs.locked) { };
  homeManager = builtins.fetchTree {
    type = "github";
    owner = "nix-community";
    repo = "home-manager";
    rev = "640725978b99076e18e069f6e7d2959124584f8f";
    narHash = "sha256-u4DIIZgznEGzByxXrxWCXK19VcMtTBmi/M9gZ7Jk9bM=";
  };
  mangoSource = builtins.fetchTree {
    type = "github";
    owner = "mangowm";
    repo = "mango";
    rev = "641c36fcbbe508c46f27b435d5a68d4e9b32f59f";
  };
  niriFlakeSource = builtins.fetchTree {
    type = "github";
    owner = "epireyn";
    repo = "niri-flake";
    rev = "7e37a989d1d81a7a0fa8ede4ca6ce7f1da81ff16";
  };
in
import ./compositor-home-manager.nix {
  inherit
    pkgs
    homeManager
    mangoSource
    niriFlakeSource
    ;
  mangoPackage = desktopPkgs.mango;
}
