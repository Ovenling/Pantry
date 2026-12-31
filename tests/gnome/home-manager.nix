{ pkgs }:
let
  lib = pkgs.lib;
  evaluate =
    enable:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        ../../nix/home-manager.nix
        ({ lib, ... }: {
          options = {
            home.packages = lib.mkOption {
              type = lib.types.listOf lib.types.package;
              default = [ ];
            };
            dconf.settings = lib.mkOption {
              type = lib.types.attrsOf lib.types.anything;
              default = { };
            };
            xdg.configFile = lib.mkOption {
              type = lib.types.attrsOf lib.types.anything;
              default = { };
            };
            systemd.user.services = lib.mkOption {
              type = lib.types.attrsOf lib.types.anything;
              default = { };
            };
            assertions = lib.mkOption {
              type = lib.types.listOf lib.types.anything;
              default = [ ];
            };
            wayland.windowManager.hyprland = {
              enable = lib.mkOption {
                type = lib.types.bool;
                default = false;
              };
              configType = lib.mkOption {
                type = lib.types.str;
                default = "lua";
              };
              extraConfig = lib.mkOption {
                type = lib.types.lines;
                default = "";
              };
            };
            wayland.windowManager.labwc = {
              enable = lib.mkOption {
                type = lib.types.bool;
                default = false;
              };
              extraConfig = lib.mkOption {
                type = lib.types.lines;
                default = "";
              };
            };
            wayland.windowManager.wayfire = {
              enable = lib.mkEnableOption "Wayfire";
              systemd = {
                enable = lib.mkEnableOption "Wayfire's systemd session" // {
                  default = true;
                };
                variables = lib.mkOption {
                  type = lib.types.listOf lib.types.str;
                  default = [ "WAYLAND_DISPLAY" ];
                };
              };
              settings.core.plugins = lib.mkOption {
                type = lib.types.separatedString " ";
                default = "";
              };
            };
          };
        })
        {
          programs.pantry = {
            enable = true;
            package = pkgs.hello;
            autostart = false;
            gnome.enable = enable;
          };
        }
      ];
    }).config;
  enabled = evaluate true;
  disabled = evaluate false;
in
assert builtins.length disabled.home.packages == 1;
assert disabled.dconf.settings == { };
assert builtins.length enabled.home.packages == 2;
assert enabled.dconf.settings."org/gnome/shell".enabled-extensions == [ "ing.ovenl.pantry" ];
assert (builtins.elemAt enabled.home.packages 1).extensionUuid == "ing.ovenl.pantry";
{
  defaultPackages = map (package: package.pname) disabled.home.packages;
  enabledPackages = map (package: package.pname) enabled.home.packages;
  enabledExtensions = enabled.dconf.settings."org/gnome/shell".enabled-extensions;
}
