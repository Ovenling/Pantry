{
  description = "Pantry — a Rust/egui desktop shelf and native transfer prototype";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      systems = [ "x86_64-linux" ];
      forSystems = nixpkgs.lib.genAttrs systems;
      perSystem = forSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          toolchain = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain.channel;
          craneLib =
            assert pkgs.rustc.version == toolchain;
            crane.mkLib pkgs;
          dependencies = import ./nix/dependencies.nix { inherit pkgs; };
          gnomeExtension = pkgs.callPackage ./nix/gnome-extension.nix { };
          inherit (dependencies) runtimeLibraries;
          commonArgs = {
            cargoVendorDir = craneLib.vendorCargoDeps {
              cargoLock = ./Cargo.lock;
              outputHashes = {
                "git+https://github.com/rust-windowing/softbuffer?rev=9a7c9caf4ac29a8ae361d68c9a5babb97e36dc70#9a7c9caf4ac29a8ae361d68c9a5babb97e36dc70" = "sha256-X8gdXyRoFeGo1RhYarenBmW+c11xgu9NuQVo/UmpOmw=";
                "git+https://github.com/Ovenling/ovenling-crossplatform?rev=1ccfcadf7a7da1317c8a8bf109ac231cf66e011c#1ccfcadf7a7da1317c8a8bf109ac231cf66e011c" = "sha256-YiF5bthinMS3JfK9g20PgO2c+CmsXZZglKb2+mGg5SU=";
                "git+https://github.com/Ovenling/ovenling-hotkeys?rev=b6ff4d7caf80a61c8f5fcc870fb89a9bf6d83372#b6ff4d7caf80a61c8f5fcc870fb89a9bf6d83372" = "sha256-XqGus5LK+OjI97H4B7xz0lR85F2cM6CTsrgd9oJ6+MA=";
                "git+https://github.com/Ovenling/ovenling-ui?rev=2306c9b9c40fcc01250957ca27e998cb21bf7473#2306c9b9c40fcc01250957ca27e998cb21bf7473" = "sha256-7pMTu7QgDqytSXZW42qZS3yO9aRPcrQ9jozoZPfFd7k=";
              };
            };
            pname = "pantry";
            inherit ((builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package) version;
            src = pkgs.lib.cleanSourceWith {
              src = ./.;
              filter =
                path: type:
                (
                  craneLib.filterCargoSources path type
                  || builtins.match ".*/(assets|packaging|tests)/.*" path != null
                  || builtins.match ".*/crates/pantry-app/src/desktop/kwin.js" path != null
                  || builtins.match ".*/crates/pantry-transfer/src/avif.c" path != null
                )
                && builtins.baseNameOf path != "__pycache__";
            };
            strictDeps = true;
            cargoExtraArgs = "--locked --workspace";
            nativeBuildInputs = dependencies.nativeBuildInputs;
            buildInputs = runtimeLibraries;
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          package = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              OVENLING_REVISION = self.shortRev or self.dirtyShortRev or "Local build";
              doCheck = false;
              nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.makeWrapper ];
              postInstall = ''
                install -Dm644 ${./LICENSE} $out/share/licenses/pantry/LICENSE
                install -Dm644 ${./packaging/THIRD-PARTY-NOTICES.txt} $out/share/licenses/pantry/THIRD-PARTY-NOTICES.txt
                install -Dm644 ${commonArgs.cargoVendorDir}/*/ovenling-hotkeys-*/LICENSE $out/share/licenses/pantry/ovenling-hotkeys-LICENSE
                install -Dm644 ${commonArgs.cargoVendorDir}/*/ovenling-hotkeys-*/protocols/xx-hotkey-v1.xml $out/share/licenses/pantry/xx-hotkey-v1.xml
                install -Dm644 assets/material-icons/LICENSE $out/share/licenses/pantry/Material-Icons.txt
                install -Dm644 assets/lucide/LICENSE $out/share/licenses/pantry/Lucide.txt
                install -Dm644 assets/twemoji/NOTICE.txt $out/share/licenses/pantry/Twemoji-NOTICE.txt
                install -Dm644 assets/twemoji/LICENSE-GRAPHICS $out/share/licenses/pantry/Twemoji-LICENSE-GRAPHICS
                test -x $out/bin/pantry-browser-host
                wrapProgram $out/bin/pantry \
                  --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibraries}
                COMPLETE=bash $out/bin/pantry > $out/pantry.bash
                COMPLETE=zsh $out/bin/pantry > $out/pantry.zsh
                COMPLETE=fish $out/bin/pantry > $out/pantry.fish
                for shell in bash zsh fish; do
                  sed -i "s|$out/bin/\.pantry-wrapped|pantry|g; s|$out/bin/pantry|pantry|g" $out/pantry.$shell
                done
                install -Dm644 $out/pantry.bash $out/share/bash-completion/completions/pantry
                install -Dm644 $out/pantry.zsh $out/share/zsh/site-functions/_pantry
                install -Dm644 $out/pantry.fish $out/share/fish/vendor_completions.d/pantry.fish
                rm $out/pantry.bash $out/pantry.zsh $out/pantry.fish
                install -Dm644 packaging/desktop/ing.ovenl.pantry.settings.desktop \
                  $out/share/applications/ing.ovenl.pantry.settings.desktop
                for size in 16 24 32 48 64 128 256 512; do
                  install -Dm644 assets/icons/''${size}x''${size}/ing.ovenl.pantry.png \
                    $out/share/icons/hicolor/''${size}x''${size}/apps/ing.ovenl.pantry.png
                done
              '';
              meta = {
                description = "Pantry native-transfer prototype";
                mainProgram = "pantry";
                license = with pkgs.lib.licenses; [
                  mit
                  cc-by-40
                ];
                platforms = systems;
              };
            }
          );
          browserExtensions = pkgs.callPackage ./nix/browser-extensions.nix { app = "pantry"; };
          checks = {
            inherit package;
            modules = import ./tests/nixos.nix {
              inherit
                self
                nixpkgs
                system
                pkgs
                ;
            };
            workspace = craneLib.cargoTest (
              commonArgs
              // {
                inherit cargoArtifacts;
                nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.dbus ];
                cargoTestExtraArgs = "-- --test-threads=1";
                preCheck = ''
                  export XDG_CACHE_HOME="$TMPDIR/cache"
                  mkdir -p "$XDG_CACHE_HOME"
                '';
                env = {
                  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibraries;
                  FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
                };
              }
            );
            browser = browserExtensions.check;
          };
        in
        {
          inherit
            package
            checks
            gnomeExtension
            browserExtensions
            ;
        }
      );
    in
    {
      packages = forSystems (system: {
        pantry = perSystem.${system}.package;
        browser-extensions = perSystem.${system}.browserExtensions.package;
        gnome-shell-extension-pantry = perSystem.${system}.gnomeExtension;
        default = perSystem.${system}.package;
      });
      apps = forSystems (
        system:
        let
          app = {
            type = "app";
            program = "${perSystem.${system}.package}/bin/pantry";
            meta.description = "Launch the Pantry desktop shelf prototype";
          };
        in
        {
          pantry = app;
          default = app;
        }
      );
      checks = forSystems (system: perSystem.${system}.checks);
      nixosModules.pantry = import ./nix/nixos.nix self;
      nixosModules.default = self.nixosModules.pantry;
      homeManagerModules.default = self.homeManagerModules.pantry;
      homeManagerModules.pantry = { lib, pkgs, ... }: {
        imports = [ ./nix/home-manager.nix ];
        programs.pantry.package = lib.mkDefault self.packages.${pkgs.stdenv.hostPlatform.system}.pantry;
        programs.pantry.gnome.package =
          lib.mkDefault
            self.packages.${pkgs.stdenv.hostPlatform.system}.gnome-shell-extension-pantry;
      };
    };
}
