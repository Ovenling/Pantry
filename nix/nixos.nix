flake:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.pantry;
  common = import ./common.nix { inherit cfg lib pkgs; };
in
{
  options.programs.pantry = common.options // {
    package = common.options.package // {
      default = flake.packages.${pkgs.stdenv.hostPlatform.system}.pantry;
      defaultText = lib.literalExpression "inputs.pantry.packages.${pkgs.stdenv.hostPlatform.system}.pantry";
    };
  };
  config = lib.mkIf cfg.enable {
    inherit (common) assertions;
    environment.systemPackages = [ cfg.package ];
    environment.etc."xdg/ing.ovenl.pantry/config.nix.toml".source = common.settingsFile;
    systemd.user.services."ing.ovenl.pantry" = {
      description = "Pantry shelf daemon";
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      # Keep the session PATH for optional helpers such as rolling-pin.
      enableDefaultPath = false;
      restartTriggers = [ common.settingsFile ];
      unitConfig.ConditionEnvironment = [ "|WAYLAND_DISPLAY" "|DISPLAY" ];
      inherit (common) serviceConfig;
      wantedBy = lib.optional cfg.autostart "graphical-session.target";
    };
  };
}
