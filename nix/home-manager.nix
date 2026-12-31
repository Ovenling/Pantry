{
  config,
  lib,
  options,
  pkgs,
  ...
}:
let
  cfg = config.programs.pantry;
  browserIdentity = builtins.fromJSON (builtins.readFile ../packaging/browser/identity.json);
  nativeHost = {
    name = browserIdentity.host;
    description = "Send to Pantry";
    path = "${cfg.package}/bin/pantry-browser-host";
    type = "stdio";
  };
  hasNativeNiri = options ? wayland.windowManager.niri.extraConfig;
  hasFlakeNiri = options ? programs.niri.settings;
  hasMango = options ? wayland.windowManager.mango.extraConfig;
  common = import ./common.nix { inherit cfg lib pkgs; };
in
{
  imports = [
    (lib.mkRemovedOptionModule [ "programs" "pantry" "pantries" ]
      "Use programs.pantry.settings.pantries, an attribute set of pantry names and optional per-pantry defaults."
    )
  ];
  options.programs.pantry = common.options // {
    hyprland.float = lib.mkEnableOption "a Hyprland Lua rule that floats Pantry before it enters the tiled layout";
    labwc.enable = lib.mkEnableOption "LabWC shelf rules for always-on-top and all workspaces";
    niri.enable = lib.mkEnableOption "Niri shelf rules for floating without initial focus";
    mango.enable = lib.mkEnableOption "Mango shelf rules and IPC session environment";
    wayfire.enable = lib.mkEnableOption "Wayfire IPC plugins for shelf stacking and remembered placement";
    browser = {
      enable = lib.mkEnableOption "per-user Native Messaging registration for Send to Pantry";
      chromeExtensionId = lib.mkOption {
        type = lib.types.nullOr (lib.types.strMatching "[a-p]{32}");
        default = browserIdentity.chromeId;
        description = "Exact Chrome extension ID. Set this for unpacked or pre-release builds.";
      };
    };
    gnome = {
      enable = lib.mkEnableOption "the optional Pantry GNOME Shell 50 extension for shelf stacking and remembered placement";
      package = lib.mkOption {
        type = lib.types.package;
        default = pkgs.callPackage ./gnome-extension.nix { };
        description = "The optional Pantry GNOME Shell extension package to install and enable.";
      };
    };
  };
  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ] ++ lib.optional cfg.gnome.enable cfg.gnome.package;
    home.file.".mozilla/native-messaging-hosts/${browserIdentity.host}.json" =
      lib.mkIf cfg.browser.enable
        {
          text = builtins.toJSON (nativeHost // { allowed_extensions = [ browserIdentity.firefoxId ]; });
        };
    xdg.configFile."google-chrome/NativeMessagingHosts/${browserIdentity.host}.json" =
      lib.mkIf (cfg.browser.enable && cfg.browser.chromeExtensionId != null)
        {
          text = builtins.toJSON (
            nativeHost // { allowed_origins = [ "chrome-extension://${cfg.browser.chromeExtensionId}/" ]; }
          );
        };
    dconf.settings = lib.mkIf cfg.gnome.enable {
      "org/gnome/shell".enabled-extensions = [ "ing.ovenl.pantry" ];
    };
    xdg.configFile."ing.ovenl.pantry/config.nix.toml" = lib.mkIf (cfg.settings != { }) {
      source = common.settingsFile;
    };
    systemd.user.services."ing.ovenl.pantry" = lib.mkIf cfg.autostart {
      Unit = {
        Description = "Pantry shelf daemon";
        ConditionEnvironment = [ "|WAYLAND_DISPLAY" "|DISPLAY" ];
        PartOf = [ "graphical-session.target" ];
        After = [ "graphical-session.target" ];
        X-Restart-Triggers = lib.optional (
          cfg.settings != { }
        ) config.xdg.configFile."ing.ovenl.pantry/config.nix.toml".source;
      };
      Service = common.serviceConfig;
      Install.WantedBy = [ "graphical-session.target" ];
    };
    assertions =
      common.assertions
      ++ lib.optionals cfg.hyprland.float [
        {
          assertion = config.wayland.windowManager.hyprland.enable;
          message = "programs.pantry.hyprland.float requires Home Manager's Hyprland module to be enabled.";
        }
        {
          assertion = config.wayland.windowManager.hyprland.configType == "lua";
          message = "programs.pantry.hyprland.float requires a Hyprland Lua configuration.";
        }
      ]
      ++ lib.optionals cfg.labwc.enable [
        {
          assertion = config.wayland.windowManager.labwc.enable;
          message = "programs.pantry.labwc.enable requires Home Manager's LabWC module to be enabled.";
        }
      ]
      ++ lib.optionals cfg.niri.enable [
        {
          assertion = hasFlakeNiri || (hasNativeNiri && config.wayland.windowManager.niri.enable);
          message = "programs.pantry.niri.enable requires Home Manager's Niri module to be enabled or niri-flake's Home Manager configuration module to be imported.";
        }
      ]
      ++ lib.optionals cfg.mango.enable [
        {
          assertion = hasMango && config.wayland.windowManager.mango.enable;
          message = "programs.pantry.mango.enable requires Mango's Home Manager module to be imported and enabled.";
        }
        {
          assertion =
            !hasMango
            || !cfg.autostart
            || !config.wayland.windowManager.mango.systemd.enable
            || lib.any (name: builtins.elem name config.wayland.windowManager.mango.systemd.variables) [
              "MANGO_INSTANCE_SIGNATURE"
              "--all"
              "-all"
            ];
          message = "Pantry autostart on Mango requires MANGO_INSTANCE_SIGNATURE in wayland.windowManager.mango.systemd.variables (or importing all variables).";
        }
      ]
      ++ lib.optionals cfg.wayfire.enable [
        {
          assertion = config.wayland.windowManager.wayfire.enable;
          message = "programs.pantry.wayfire.enable requires Home Manager's Wayfire module to be enabled.";
        }
        {
          assertion =
            !cfg.autostart
            || !config.wayland.windowManager.wayfire.systemd.enable
            || lib.any (name: builtins.elem name config.wayland.windowManager.wayfire.systemd.variables) [
              "WAYFIRE_SOCKET"
              "--all"
              "-all"
            ];
          message = "Pantry autostart on Wayfire requires WAYFIRE_SOCKET in wayland.windowManager.wayfire.systemd.variables (or importing all variables).";
        }
      ];
    programs = lib.optionalAttrs hasFlakeNiri {
      niri.settings.window-rules = lib.mkIf cfg.niri.enable (
        lib.mkAfter [
          {
            matches = [ { app-id = "^ing[.]ovenl[.]pantry$"; } ];
            open-floating = true;
            open-focused = false;
          }
        ]
      );
    };
    wayland.windowManager = {
      labwc.extraConfig = lib.mkIf cfg.labwc.enable (builtins.readFile ./labwc-window-rules.xml);
      wayfire.settings.core.plugins = lib.mkIf cfg.wayfire.enable (
        lib.mkBefore "ipc ipc-rules wm-actions"
      );
      wayfire.systemd.variables = lib.mkIf cfg.wayfire.enable (lib.mkOptionDefault [ "WAYFIRE_SOCKET" ]);
      hyprland.extraConfig = lib.mkIf cfg.hyprland.float ''
        -- Keep the surface compositor-transparent until Pantry has restored its
        -- saved position. This also covers frames drawn before its UI is ready.
        hl.window_rule {
          name = "pantry-float-on-map",
          match = { class = [[^ing\.ovenl\.pantry$]] },
          float = true,
          no_initial_focus = true,
          decorate = false,
          border_size = 0,
          no_shadow = true,
          no_blur = true,
          no_anim = true,
          rounding = 0,
          opacity = "0 override 0 override 0 override",
        }
        hl.window_rule {
          name = "pantry-reveal-after-placement",
          match = { class = [[^ing\.ovenl\.pantry$]], tag = "pantry-placed" },
          opacity = "1 override 1 override 1 override",
        }
      '';
    }
    // lib.optionalAttrs (hasNativeNiri && !hasFlakeNiri) {
      niri.extraConfig = lib.mkIf cfg.niri.enable (
        lib.mkAfter (builtins.readFile ./niri-window-rules.kdl)
      );
    }
    // lib.optionalAttrs hasMango {
      mango = lib.mkIf cfg.mango.enable {
        extraConfig = lib.mkAfter (builtins.readFile ./mango-window-rules.conf);
        systemd.variables = lib.mkOptionDefault [ "MANGO_INSTANCE_SIGNATURE" ];
        # Emit Mango's session-import hook even when there are no user commands.
        autostart_sh = lib.mkIf config.wayland.windowManager.mango.systemd.enable (lib.mkBefore ":");
      };
    };
  };
}
