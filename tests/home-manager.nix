{
  pkgs,
  module ? ../nix/home-manager.nix,
}:
let
  lib = pkgs.lib;
  evaluate =
    settings: extra:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        module
        {
          options = {
            home.packages = lib.mkOption {
              type = lib.types.listOf lib.types.package;
              default = [ ];
            };
            home.file = lib.mkOption {
              type = lib.types.attrsOf lib.types.anything;
              default = { };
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
                  default = [
                    "DISPLAY"
                    "WAYLAND_DISPLAY"
                    "XDG_CURRENT_DESKTOP"
                  ];
                };
              };
              settings = lib.mkOption {
                type = lib.types.submodule {
                  freeformType = lib.types.attrsOf (lib.types.attrsOf lib.types.anything);
                  options.core.plugins = lib.mkOption {
                    type = lib.types.separatedString " ";
                    default = "";
                  };
                };
                default = { };
              };
            };
          };
        }
        {
          programs.pantry = {
            enable = true;
            package = pkgs.hello;
            inherit settings;
          };
        }
        extra
      ];
    }).config;
  configured = evaluate {
    globalShortcuts.toggle = [ ];
    imports.avoid_duplicates = true;
    view = {
      mode = "squares";
      grouping = "type";
      row_width = 240;
      show_close_button = true;
      close_button_position = "left";
    };
    pantries = {
      "Main Shelf" = { };
      Work = {
        theme = "Dracula";
        mode = "rows";
        grouping = "color";
        row_width = 320;
        show_close_button = false;
        close_button_position = "right";
        avoid_duplicates = false;
      };
    };
  } { };
  default = evaluate { } { };
  browser = evaluate { } {
    programs.pantry.browser = {
      enable = true;
      chromeExtensionId = "abcdefghijklmnopabcdefghijklmnop";
    };
  };
  firefoxHost = ".mozilla/native-messaging-hosts/ing.ovenl.pantry.json";
  chromeHost = "google-chrome/NativeMessagingHosts/ing.ovenl.pantry.json";
  manifest = text: builtins.fromJSON (builtins.unsafeDiscardStringContext text);
  firefoxManifest = manifest browser.home.file.${firefoxHost}.text;
  chromeManifest = manifest browser.xdg.configFile.${chromeHost}.text;
  empty = evaluate { pantries = { }; } { };
  other = evaluate { pantries.Work = { }; } { };
  old = evaluate { } { programs.pantry.pantries = [ "old" ]; };
  labwc = evaluate { } {
    programs.pantry.labwc.enable = true;
    wayland.windowManager.labwc.enable = true;
    wayland.windowManager.labwc.extraConfig = "<existing />";
  };
  labwcMissing = evaluate { } { programs.pantry.labwc.enable = true; };
  wayfire = evaluate { } {
    programs.pantry.wayfire.enable = true;
    wayland.windowManager.wayfire = {
      enable = true;
      settings = {
        core.plugins = "command move resize";
        command.binding_terminal = "<super> KEY_ENTER";
        command.command_terminal = "foot";
      };
    };
  };
  wayfireMissing = evaluate { } { programs.pantry.wayfire.enable = true; };
  wayfireDisabled = evaluate { } {
    wayland.windowManager.wayfire = {
      enable = true;
      settings.core.plugins = "command move resize";
    };
  };
  wayfireCustomVariables = evaluate { } {
    programs.pantry.wayfire.enable = true;
    wayland.windowManager.wayfire = {
      enable = true;
      systemd.variables = [
        "WAYLAND_DISPLAY"
        "WAYFIRE_SOCKET"
        "CUSTOM_VARIABLE"
      ];
    };
  };
  wayfireMissingSocket = evaluate { } {
    programs.pantry.wayfire.enable = true;
    wayland.windowManager.wayfire = {
      enable = true;
      systemd.variables = [ "WAYLAND_DISPLAY" ];
    };
  };
  wayfireAllVariables = evaluate { } {
    programs.pantry.wayfire.enable = true;
    wayland.windowManager.wayfire = {
      enable = true;
      systemd.variables = [ "--all" ];
    };
  };
  wayfireExternalSession = evaluate { } {
    programs.pantry.wayfire.enable = true;
    wayland.windowManager.wayfire = {
      enable = true;
      systemd.enable = false;
      systemd.variables = [ "CUSTOM_VARIABLE" ];
    };
  };
  wayfireManualStart = evaluate { } {
    programs.pantry = {
      wayfire.enable = true;
      autostart = false;
    };
    wayland.windowManager.wayfire = {
      enable = true;
      systemd.variables = [ "CUSTOM_VARIABLE" ];
    };
  };
  pantryDisabled = evaluate { } {
    programs.pantry = {
      enable = lib.mkForce false;
      wayfire.enable = true;
    };
    wayland.windowManager.wayfire.settings.core.plugins = "command";
  };
  command = config: config.systemd.user.services."ing.ovenl.pantry".Service.ExecStart;
  valid = config: builtins.all (a: a.assertion) config.assertions;
  accepted =
    settings:
    (builtins.tryEval (builtins.toJSON (evaluate settings { }).programs.pantry.settings)).success;
in
assert lib.hasInfix "--managed-shelf 'Main Shelf'" (command configured);
assert lib.hasInfix "--managed-shelf Work" (command configured);
assert lib.hasInfix "--managed-shelf 'Main Shelf'" (command default);
assert !(lib.hasInfix "--managed-shelf" (command empty));
assert !(lib.hasInfix "Main Shelf" (command other));
assert valid configured;
assert !(builtins.hasAttr firefoxHost default.home.file);
assert !(builtins.hasAttr chromeHost default.xdg.configFile);
assert firefoxManifest.allowed_extensions == [ "send_to_pantry@ovenl.ing" ];
assert chromeManifest.allowed_origins == [ "chrome-extension://abcdefghijklmnopabcdefghijklmnop/" ];
assert firefoxManifest.path == "${pkgs.hello}/bin/pantry-browser-host";
assert chromeManifest.path == firefoxManifest.path;
assert !default.programs.pantry.labwc.enable;
assert default.wayland.windowManager.labwc.extraConfig == "";
assert valid labwc;
assert !(valid labwcMissing);
assert lib.hasInfix "<existing />" labwc.wayland.windowManager.labwc.extraConfig;
assert lib.hasInfix ''identifier="ing.ovenl.pantry"'' labwc.wayland.windowManager.labwc.extraConfig;
assert lib.hasInfix ''name="ToggleAlwaysOnTop"'' labwc.wayland.windowManager.labwc.extraConfig;
assert lib.hasInfix ''name="ToggleOmnipresent"'' labwc.wayland.windowManager.labwc.extraConfig;
assert !(lib.hasInfix "ing.ovenl.pantry.settings" labwc.wayland.windowManager.labwc.extraConfig);
assert !default.programs.pantry.wayfire.enable;
assert default.wayland.windowManager.wayfire.settings.core.plugins == "";
assert valid wayfire;
assert !(valid wayfireMissing);
assert
  wayfire.wayland.windowManager.wayfire.settings.core.plugins
  == "ipc ipc-rules wm-actions command move resize";
assert
  wayfire.wayland.windowManager.wayfire.settings.command == {
    binding_terminal = "<super> KEY_ENTER";
    command_terminal = "foot";
  };
assert wayfireDisabled.wayland.windowManager.wayfire.settings.core.plugins == "command move resize";
assert builtins.elem "WAYFIRE_SOCKET" wayfire.wayland.windowManager.wayfire.systemd.variables;
assert builtins.elem "WAYLAND_DISPLAY" wayfire.wayland.windowManager.wayfire.systemd.variables;
assert
  !(builtins.elem "WAYFIRE_SOCKET" wayfireDisabled.wayland.windowManager.wayfire.systemd.variables);
assert valid wayfireCustomVariables;
assert
  wayfireCustomVariables.wayland.windowManager.wayfire.systemd.variables == [
    "WAYLAND_DISPLAY"
    "WAYFIRE_SOCKET"
    "CUSTOM_VARIABLE"
  ];
assert !(valid wayfireMissingSocket);
assert valid wayfireAllVariables;
assert valid wayfireExternalSession;
assert valid wayfireManualStart;
assert valid pantryDisabled;
assert pantryDisabled.wayland.windowManager.wayfire.settings.core.plugins == "command";
assert
  !(builtins.elem "WAYFIRE_SOCKET" pantryDisabled.wayland.windowManager.wayfire.systemd.variables);
assert accepted { pantries.Work = { }; };
assert accepted { pantries.Work.avoid_duplicates = true; };
assert configured.programs.pantry.settings.globalShortcuts.toggle == [ ];
assert default.programs.pantry.settings.globalShortcuts.toggle == null;
assert !(accepted { globalShortcuts.toggle = "F9"; });
assert configured.programs.pantry.settings.imports.avoid_duplicates;
assert configured.programs.pantry.settings.pantries.Work.avoid_duplicates == false;
assert default.programs.pantry.settings.pantries."Main Shelf".avoid_duplicates == null;
assert configured.programs.pantry.settings.view.show_close_button;
assert configured.programs.pantry.settings.view.grouping == "type";
assert configured.programs.pantry.settings.view.close_button_position == "left";
assert configured.programs.pantry.settings.pantries.Work.show_close_button == false;
assert configured.programs.pantry.settings.pantries.Work.grouping == "color";
assert configured.programs.pantry.settings.pantries.Work.close_button_position == "right";
assert configured.programs.pantry.settings.pantries."Main Shelf".show_close_button == null;
assert default.programs.pantry.settings.pantries."Main Shelf".grouping == null;
assert configured.programs.pantry.settings.pantries."Main Shelf".close_button_position == null;
assert accepted { pantries.Work.close_button_position = "left"; };
assert !(valid old);
assert
  !(valid (
    evaluate {
      view.allow_rows = false;
      pantries.Work.allow_squares = false;
    } { }
  ));
assert !(accepted { pantries."../escape" = { }; });
assert !(accepted { pantries.Work.mode = "tiles"; });
assert !(accepted { pantries.Work.grouping = "other"; });
assert !(accepted { pantries.Work.row_width = 321; });
assert !(accepted { pantries.Work.square_size = 63; });
assert !(accepted { pantries.Work.unknown = true; });
assert !(accepted { pantries.Work.show_close_button = "true"; });
assert !(accepted { pantries.Work.close_button_position = "center"; });
assert !(accepted { pantries.Work.avoid_duplicates = "true"; });
{
  inherit (configured.programs.pantry) settings;
  execStart = command configured;
  defaultExecStart = command default;
  emptyExecStart = command empty;
  generated = configured.xdg.configFile."ing.ovenl.pantry/config.nix.toml".source;
  wayfireConfig = lib.generators.toINI { } wayfire.wayland.windowManager.wayfire.settings;
}
