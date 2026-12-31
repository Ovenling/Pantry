{
  pkgs,
  homeManager,
  mangoSource,
  mangoPackage,
  niriFlakeSource,
}:
let
  lib = pkgs.lib;
  evaluate =
    modules:
    (import (homeManager + "/modules") {
      inherit pkgs;
      configuration = {
        imports = [ ../nix/home-manager.nix ] ++ modules;
        home = {
          username = "pantry-test";
          homeDirectory = "/home/pantry-test";
          stateVersion = "26.05";
        };
        programs.pantry = {
          enable = true;
          package = pkgs.hello;
        };
      };
    }).config;
  accepted = modules: (builtins.tryEval (evaluate modules).home.username).success;
  niriConfig = ''
    binds {
      Mod+Return {
        spawn "foot"
      }
    }
  '';
  nativeNiriModule = {
    wayland.windowManager.niri = {
      enable = true;
      package = pkgs.niri;
      portalPackage = null;
      xwaylandSatellitePackage = null;
      extraConfig = niriConfig;
    };
  };
  nativeNiri = evaluate [
    nativeNiriModule
    { programs.pantry.niri.enable = true; }
  ];
  nativeNiriDisabled = evaluate [ nativeNiriModule ];
  niriFlake = (import (niriFlakeSource + "/flake.nix")).outputs {
    self = niriFlake;
    nixpkgs.lib = lib;
    nixpkgs-stable = { };
  };
  flakeNiriModule = {
    imports = [ niriFlake.homeModules.config ];
    programs.niri = {
      package = pkgs.niri;
      settings = {
        layout.gaps = 12;
        window-rules = [
          {
            matches = [ { app-id = "^foot$"; } ];
            open-floating = false;
          }
        ];
      };
    };
  };
  flakeNiri = evaluate [
    flakeNiriModule
    { programs.pantry.niri.enable = true; }
  ];
  flakeNiriDisabled = evaluate [ flakeNiriModule ];
  mangoModule = import (mangoSource + "/nix/hm-modules.nix") {
    packages.${pkgs.stdenv.hostPlatform.system}.mango = mangoPackage;
  };
  mangoConfig = "bind=SUPER,Return,spawn,foot\n";
  baseMango = {
    imports = [ mangoModule ];
    wayland.windowManager.mango = {
      enable = true;
      package = mangoPackage;
      settings.focused_opacity = 0.95;
      extraConfig = mangoConfig;
    };
  };
  mango = evaluate [
    baseMango
    { programs.pantry.mango.enable = true; }
  ];
  mangoDisabled = evaluate [ baseMango ];
  mangoCustom = evaluate [
    baseMango
    {
      programs.pantry.mango.enable = true;
      wayland.windowManager.mango = {
        autostart_sh = "echo custom-autostart";
        systemd.variables = [
          "WAYLAND_DISPLAY"
          "MANGO_INSTANCE_SIGNATURE"
          "CUSTOM_VARIABLE"
        ];
      };
    }
  ];
  pantryDisabled = evaluate [
    nativeNiriModule
    baseMango
    {
      programs.pantry = {
        enable = lib.mkForce false;
        niri.enable = true;
        mango.enable = true;
      };
    }
  ];
  noNiriModule = {
    disabledModules = [ "services/window-managers/niri.nix" ];
  };
  absentModules = evaluate [ noNiriModule ];
  nativeRule = nativeNiri.wayland.windowManager.niri.extraConfig;
  flakeRule = lib.last flakeNiri.programs.niri.settings.window-rules;
  mangoRule = mango.wayland.windowManager.mango.extraConfig;
  mangoAutostart = mango.xdg.configFile."mango/autostart.sh".source;
in
assert lib.hasInfix niriConfig nativeRule;
assert lib.hasInfix ''app-id="^ing[.]ovenl[.]pantry$"'' nativeRule;
assert lib.hasInfix "open-floating true" nativeRule;
assert lib.hasInfix "open-focused false" nativeRule;
assert nativeNiriDisabled.wayland.windowManager.niri.extraConfig == niriConfig;
assert builtins.length flakeNiri.programs.niri.settings.window-rules == 2;
assert builtins.length flakeNiriDisabled.programs.niri.settings.window-rules == 1;
assert flakeRule.open-floating;
assert !flakeRule.open-focused;
assert builtins.match (builtins.head flakeRule.matches).app-id "ing.ovenl.pantry" != null;
assert builtins.match (builtins.head flakeRule.matches).app-id "ing.ovenl.pantry.settings" == null;
assert lib.hasInfix "gaps 12" flakeNiri.programs.niri.finalConfig;
assert lib.hasInfix mangoConfig mangoRule;
assert lib.hasInfix "appid:^ing[.]ovenl[.]pantry$" mangoRule;
assert lib.hasInfix "isfloating:1" mangoRule;
assert lib.hasInfix "isopensilent:1" mangoRule;
assert lib.hasInfix "isoverlay:1" mangoRule;
assert lib.hasInfix "isglobal:1" mangoRule;
assert mango.wayland.windowManager.mango.settings.focused_opacity == 0.95;
assert builtins.elem "MANGO_INSTANCE_SIGNATURE" mango.wayland.windowManager.mango.systemd.variables;
assert builtins.elem "WAYLAND_DISPLAY" mango.wayland.windowManager.mango.systemd.variables;
assert lib.hasInfix "MANGO_INSTANCE_SIGNATURE" mangoAutostart.drvAttrs.text;
assert lib.hasInfix "start mango-session.target" mangoAutostart.drvAttrs.text;
assert lib.hasInfix "custom-autostart"
  mangoCustom.xdg.configFile."mango/autostart.sh".source.drvAttrs.text;
assert builtins.elem "CUSTOM_VARIABLE" mangoCustom.wayland.windowManager.mango.systemd.variables;
assert mangoDisabled.wayland.windowManager.mango.extraConfig == mangoConfig;
assert mangoDisabled.wayland.windowManager.mango.autostart_sh == "";
assert
  !(builtins.elem "MANGO_INSTANCE_SIGNATURE" mangoDisabled.wayland.windowManager.mango.systemd.variables);
assert pantryDisabled.wayland.windowManager.niri.extraConfig == niriConfig;
assert pantryDisabled.wayland.windowManager.mango.extraConfig == mangoConfig;
assert pantryDisabled.wayland.windowManager.mango.autostart_sh == "";
assert !absentModules.programs.pantry.niri.enable;
assert !absentModules.programs.pantry.mango.enable;
assert !(accepted [ { programs.pantry.niri.enable = true; } ]);
assert
  !(accepted [
    noNiriModule
    { programs.pantry.niri.enable = true; }
  ]);
assert !(accepted [ { programs.pantry.mango.enable = true; } ]);
assert
  !(accepted [
    baseMango
    {
      programs.pantry.mango.enable = true;
      wayland.windowManager.mango.systemd.variables = [ "WAYLAND_DISPLAY" ];
    }
  ]);
assert accepted [
  baseMango
  {
    programs.pantry.mango.enable = true;
    wayland.windowManager.mango.systemd.variables = [ "--all" ];
  }
];
assert accepted [
  baseMango
  {
    programs.pantry = {
      mango.enable = true;
      autostart = false;
    };
    wayland.windowManager.mango.systemd.variables = [ "WAYLAND_DISPLAY" ];
  }
];
assert accepted [
  baseMango
  {
    programs.pantry.mango.enable = true;
    wayland.windowManager.mango.systemd = {
      enable = false;
      variables = [ "WAYLAND_DISPLAY" ];
    };
  }
];
{
  niri = nativeRule;
  niriFlake = flakeNiri.programs.niri.finalConfig;
  mango = mangoRule;
  mangoSessionVariables = mango.wayland.windowManager.mango.systemd.variables;
  artifacts = [
    nativeNiri.xdg.configFile."niri/config.kdl".source
    flakeNiri.xdg.configFile.niri-config.source
    mango.xdg.configFile."mango/config.conf".source
    mangoAutostart
  ];
}
