{ lib, stdenvNoCC }:
stdenvNoCC.mkDerivation {
  pname = "gnome-shell-extension-pantry";
  inherit ((builtins.fromTOML (builtins.readFile ../Cargo.toml)).workspace.package) version;
  src = ../gnome/extension;
  dontBuild = true;
  installPhase = ''
    runHook preInstall
    destination="$out/share/gnome-shell/extensions/ing.ovenl.pantry"
    mkdir -p "$destination"
    cp metadata.json *.js "$destination/"
    runHook postInstall
  '';
  passthru.extensionUuid = "ing.ovenl.pantry";
  meta = {
    description = "Optional native Wayland shelf placement for Pantry on GNOME Shell 50";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
  };
}
