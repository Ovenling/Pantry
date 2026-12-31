{
  self,
  nixpkgs,
  system,
  pkgs,
}:
let
  inherit (pkgs) lib;
  package = self.packages.${system}.pantry;
  service = "ing.ovenl.pantry";
  file = "xdg/${service}/config.nix.toml";
  evaluate =
    module: pantry:
    (nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        module
        {
          system.stateVersion = "25.11";
          programs.pantry = pantry;
        }
      ];
    }).config;
  disabled = evaluate self.nixosModules.default { };
  enabled = evaluate self.nixosModules.pantry { enable = true; };
  unit = enabled.systemd.user.services.${service};
  custom = evaluate self.nixosModules.default {
    enable = true;
    autostart = false;
    package = pkgs.hello;
    settings = {
      theme = "dracula";
      globalShortcuts.toggle = [ "Ctrl+Alt+J" ];
      animation.shelf = false;
      view.mode = "rows";
      pantries."Work Shelf" = {
        grouping = "color";
        row_width = 240;
        avoid_duplicates = true;
      };
    };
  };
  manual = custom.systemd.user.services.${service};
  configFile = custom.environment.etc.${file}.source;
  hm = import ./home-manager.nix {
    inherit pkgs;
    module = self.homeManagerModules.pantry;
  };
in
assert self.packages.${system}.default == package;
assert self.homeManagerModules ? default;
assert !(disabled.environment.etc ? ${file});
assert !(disabled.systemd.user.services ? ${service});
assert !(builtins.elem package disabled.environment.systemPackages);
assert !(enabled.systemd.services ? ${service});
assert builtins.elem package enabled.environment.systemPackages;
assert unit.wantedBy == [ "graphical-session.target" ];
assert unit.partOf == [ "graphical-session.target" ];
assert unit.after == [ "graphical-session.target" ];
assert unit.unitConfig.ConditionEnvironment == [ "|WAYLAND_DISPLAY" "|DISPLAY" ];
assert unit.restartTriggers == [ enabled.environment.etc.${file}.source ];
assert lib.hasInfix "X-Restart-Triggers=" enabled.systemd.user.units."${service}.service".text;
assert !(unit.environment ? PATH);
assert !(lib.hasInfix "PATH=" enabled.systemd.user.units."${service}.service".text);
assert
  unit.serviceConfig.ExecStart
  == "${lib.getExe package} --daemon --replace --managed-shelf 'Main Shelf'";
assert unit.serviceConfig.ExecStop == "${lib.getExe package} --stop-daemon";
assert unit.serviceConfig.Restart == "on-failure";
assert builtins.elem pkgs.hello custom.environment.systemPackages;
assert manual.wantedBy == [ ];
assert
  manual.serviceConfig.ExecStart
  == "${lib.getExe pkgs.hello} --daemon --replace --managed-shelf 'Work Shelf'";
assert manual.serviceConfig.ExecStop == "${lib.getExe pkgs.hello} --stop-daemon";
assert hm.defaultExecStart != "";
pkgs.runCommand "pantry-modules"
  {
    nativeBuildInputs = [ pkgs.python3 ];
    passthru = { inherit configFile; };
  }
  ''
    python3 ${./system-defaults.py} ${lib.getExe package} ${configFile}
    touch "$out"
  ''
