{
  cfg,
  lib,
  pkgs,
}:
let
  toml = pkgs.formats.toml { };
  viewSettings = cfg.settings.view or { };
  validName =
    name:
    builtins.stringLength name <= 48 && builtins.match "[A-Za-z0-9_-]+( [A-Za-z0-9_-]+)*" name != null;
  optional =
    type:
    lib.mkOption {
      type = lib.types.nullOr type;
      default = null;
    };
  numberBetween =
    minimum: maximum:
    lib.types.addCheck (lib.types.either lib.types.int lib.types.float) (
      value: value >= minimum && value <= maximum
    );
  pantryType = lib.types.submodule {
    options = {
      toggle = optional (lib.types.listOf lib.types.str);
      theme = optional lib.types.str;
      mode = optional (
        lib.types.enum [
          "squares"
          "rows"
        ]
      );
      grouping = optional (
        lib.types.enum [
          "flat"
          "type"
          "color"
        ]
      );
      square_size = optional (numberBetween 64 256);
      row_width = optional (numberBetween 160 320);
      hide_shelf_name = optional lib.types.bool;
      show_close_button = optional lib.types.bool;
      close_button_position = optional (
        lib.types.enum [
          "left"
          "right"
        ]
      );
      avoid_duplicates = optional lib.types.bool;
      allow_rows = optional lib.types.bool;
      allow_squares = optional lib.types.bool;
    };
  };
  generatedSettings =
    (builtins.removeAttrs cfg.settings [ "globalShortcuts" ])
    // {
      pantries = lib.mapAttrs (
        _: values: lib.filterAttrs (_: value: value != null) values
      ) cfg.settings.pantries;
    }
    // lib.optionalAttrs (cfg.settings.globalShortcuts.toggle != null) {
      global_shortcuts = { inherit (cfg.settings.globalShortcuts) toggle; };
    };
  allowed =
    pantry: field: if pantry.${field} != null then pantry.${field} else viewSettings.${field} or true;
  shelfArg =
    name:
    if lib.hasPrefix "-" name then
      "--managed-shelf=${lib.escapeShellArg name}"
    else
      "--managed-shelf ${lib.escapeShellArg name}";
in
{
  options = {
    enable = lib.mkEnableOption "Pantry desktop shelves";
    package = lib.mkOption {
      type = lib.types.package;
      description = "The Pantry package to install.";
    };
    autostart = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Start the configured shelves hidden with the graphical session.";
    };
    settings = lib.mkOption {
      type = lib.types.submodule {
        freeformType = toml.type;
        options.globalShortcuts.toggle = lib.mkOption {
          type = lib.types.nullOr (lib.types.listOf lib.types.str);
          default = null;
          description = "Global keys to toggle Main Shelf. Defaults to Ctrl+Alt+P. An empty list disables the shortcut.";
        };
        options.pantries = lib.mkOption {
          type = lib.types.attrsOf pantryType;
          apply =
            pantries:
            if builtins.all validName (builtins.attrNames pantries) then
              pantries
            else
              throw "Pantry names must contain 1–48 letters, digits, hyphens, or underscores, separated by single spaces.";
          default = {
            "Main Shelf" = { };
          };
          description = "Pantries loaded by the shared daemon, keyed by name. An optional toggle list binds keys or a single modifier gesture such as Ctrl+Shake. Multiple shelves may share a binding. Optional flat theme/view values and avoid_duplicates override global defaults; saved shelf overrides take precedence.";
        };
      };
      default = { };
      example = {
        theme = "darcula";
        pantries = {
          "Main Shelf" = { };
          Work = {
            theme = "Dracula";
            mode = "rows";
            grouping = "color";
            row_width = 320;
            close_button_position = "left";
            avoid_duplicates = true;
          };
        };
        renderer = "cpu";
        integrations.rolling_pin = true;
        imports.avoid_duplicates = false;
        animation = {
          shelf = true;
          items = true;
        };
        view = {
          mode = "squares";
          grouping = "flat";
          square_size = 128;
          hide_shelf_name = false;
          show_close_button = true;
          close_button_position = "right";
          allow_rows = true;
          allow_squares = true;
        };
      };
      description = "Application and per-pantry defaults written to Pantry's read-only config.nix.toml. pantries maps names to optional flat theme/view settings and avoid_duplicates. imports.avoid_duplicates defaults to false; enabling it highlights existing exact matches instead of adding duplicate items. The per-pantry avoid_duplicates field overrides that global default. integrations.rolling_pin enables the optional image pinning action (requires rolling-pin on PATH). renderer accepts cpu or gpu; animation.shelf and animation.items control motion; view.allow_rows and view.allow_squares control available modes; view.hide_shelf_name hides shelf headers. view.show_close_button shows a button that hides the shelf and defaults to true. view.close_button_position accepts left or right and defaults to right. Writable preferences and saved shelf overrides may override individual values.";
    };
  };
  settingsFile = toml.generate "pantry-config.nix.toml" generatedSettings;
  serviceConfig = {
    Type = "exec";
    ExecStart = "${lib.getExe cfg.package} --daemon --replace ${
      lib.concatMapStringsSep " " shelfArg (builtins.attrNames cfg.settings.pantries)
    }";
    ExecStop = "${lib.getExe cfg.package} --stop-daemon";
    Restart = "on-failure";
    RestartSec = 2;
  };
  assertions = [
    {
      assertion = builtins.elem (cfg.settings.renderer or "cpu") [
        "cpu"
        "gpu"
      ];
      message = "programs.pantry.settings.renderer must be cpu or gpu.";
    }
    {
      assertion = (viewSettings.allow_rows or true) || (viewSettings.allow_squares or true);
      message = "Pantry requires at least one of settings.view.allow_rows or settings.view.allow_squares.";
    }
  ]
  ++ lib.mapAttrsToList (name: pantry: {
    assertion = allowed pantry "allow_rows" || allowed pantry "allow_squares";
    message = "Pantry '${name}' requires at least one of allow_rows or allow_squares after inheriting settings.view.";
  }) cfg.settings.pantries;
}
