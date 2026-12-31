{ pkgs, inputs, ... }:
let
  dependencies = import ./nix/dependencies.nix { inherit pkgs; };
  expectedRust = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain.channel;
  desktopPkgs = import inputs.desktop-nixpkgs {
    system = pkgs.stdenv.hostPlatform.system;
  };
in
{
  # Use the same pinned native inputs as packaging without evaluating the flake.
  packages =
    assert pkgs.rustc.version == expectedRust;
    dependencies.nativeBuildInputs
    ++ dependencies.runtimeLibraries
    ++ (with pkgs; [
      rustc
      cargo
      rustfmt
      clippy
      rust-analyzer
      nixfmt
      stdenv.cc
      dbus
      wl-clipboard
      nodejs
      python3
    ]);
  env.LD_LIBRARY_PATH = "${pkgs.lib.makeLibraryPath dependencies.runtimeLibraries}";

  scripts.dev-fmt.exec = "cargo fmt --all --check";
  scripts.dev-lint.exec = "cargo clippy --workspace --all-targets --locked -- -D warnings";
  scripts.dev-test.exec = "cargo test --workspace --locked -- --test-threads=1";
  scripts.dev-test-browser.exec = "node --test tests/browser_extension.mjs";
  scripts.dev-check.exec = ''
    set -euo pipefail
    dev-env-check
    dev-fmt
    dev-lint
    dev-test
    dev-test-browser
  '';
  scripts.dev-env-check.exec = ''
    set -euo pipefail
    echo "Checking pinned Rust and native development dependencies"
    test "$(rustc --version | cut -d ' ' -f 2)" = "${expectedRust}"
    test "$(cargo --version)" = "$(${pkgs.cargo}/bin/cargo --version)"
    cargo clippy --version
    cargo fmt --version
    rust-analyzer --version
    nixfmt --version
    pkg-config --modversion wayland-client xkbcommon x11 xcursor xi xrandr egl gl xrender xfixes fontconfig libavif
    probe_dir=$(mktemp -d)
    trap 'rm -rf "$probe_dir"' EXIT
    cat > "$probe_dir/native.c" <<'EOF'
    #include <wayland-client.h>
    #include <xkbcommon/xkbcommon.h>
    #include <X11/Xlib.h>
    #include <EGL/egl.h>
    #include <fontconfig/fontconfig.h>
    int main(void) {
      struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
      if (!context) return 1;
      xkb_context_unref(context);
      return 0;
    }
    EOF
    cc "$probe_dir/native.c" -o "$probe_dir/native" $(pkg-config --cflags --libs wayland-client xkbcommon x11 xcursor xi xrandr egl gl xrender xfixes fontconfig)
    "$probe_dir/native"
    cargo metadata --locked --offline --no-deps --format-version 1 > /dev/null
  '';
  # Environment checks are lightweight; run dev-check explicitly for the Rust suite.
  enterTest = "dev-env-check";

  profiles.windows.module = {
    packages = with pkgs; [ nsis cmake meson ninja nasm pkg-config curl gnutar gzip xz ];
    scripts.windows-cargo.exec = ''
      set -euo pipefail
      toolchain=$(${pkgs.rustup}/bin/rustup which --toolchain stable rustc)
      export PATH="$(dirname "$toolchain"):${pkgs.pkgsCross.mingwW64.stdenv.cc}/bin:$PATH"
      export NIX_LDFLAGS_x86_64_w64_mingw32="-L${pkgs.pkgsCross.mingwW64.windows.pthreads}/lib"
      export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
      export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=-static"
      export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
      export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
      export RANLIB_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ranlib
      if [[ "$1" == windows-installer ]]; then
        exec bash packaging/windows/build.sh
      fi
      exec cargo "$@"
    '';
    scripts.windows-installer.exec = "windows-cargo windows-installer";
  };

  profiles.native-tests.module = {
    packages = with pkgs; [
      sway-unwrapped
      swaybg
      wtype
      wl-clipboard
      firefox
      chromium
      nautilus
      grim
      dbus
      glib.bin
      (python3.withPackages (p: [
        p.python-xlib
        p.pillow
        p.dbus-next
      ]))
      xorg-server
      xclip
      xdotool
      niri
      desktopPkgs.mango
      desktopPkgs.labwc
      desktopPkgs.wayfire
      gnome-shell
      mutter
      kdePackages.kwin
      kdePackages.plasma-workspace
      kdePackages.plasma-desktop
      kdePackages.kactivitymanagerd
      bubblewrap
      gjs
      wayland-utils
    ];
    env.PANTRY_TEST_AT_SPI_LAUNCHER = "${pkgs.at-spi2-core}/libexec/at-spi-bus-launcher";
    # Private compositor fixtures select Mesa without changing the host desktop.
    env.PANTRY_TEST_MESA = "${pkgs.mesa}";
    env.PANTRY_TEST_PLASMA_DESKTOP = "${pkgs.kdePackages.plasma-desktop}";
    env.PANTRY_TEST_KACTIVITYMANAGERD = "${pkgs.kdePackages.kactivitymanagerd}/libexec/kactivitymanagerd";
    # Mango's scenefx renderer needs DMA-BUFs; the owned VM supplies a virtual
    # render node backed by host software rendering, without host device changes.
    env.PANTRY_TEST_VM_MESA = "${desktopPkgs.mesa}";
    env.PANTRY_TEST_VM_FONTCONFIG = "${pkgs.makeFontsConf {
      fontDirectories = [ pkgs.dejavu_fonts ];
    }}";
    env.PANTRY_TEST_VM_QEMU = "${desktopPkgs.qemu}/bin/qemu-system-x86_64";
    env.PANTRY_TEST_VM_KERNEL = "${desktopPkgs.linuxPackages.kernel}";
    env.PANTRY_TEST_VM_MODULES = "${desktopPkgs.linuxPackages.kernel.modules}";
    env.PANTRY_TEST_VM_KERNEL_VERSION = desktopPkgs.linuxPackages.kernel.modDirVersion;
    env.PANTRY_TEST_VM_SHELL = "${desktopPkgs.pkgsStatic.busybox}/bin/sh";
    env.PANTRY_TEST_VM_MOUNT = "${desktopPkgs.util-linux}/bin/mount";
    env.PANTRY_TEST_VM_INSMOD = "${desktopPkgs.kmod}/bin/insmod";
    env.PANTRY_TEST_VM_MODPROBE = "${desktopPkgs.kmod}/bin/modprobe";
    env.PANTRY_TEST_GTK_TYPELIB_PATH = pkgs.lib.makeSearchPath "lib/girepository-1.0" [
      pkgs.gtk4
      pkgs.gdk-pixbuf
      pkgs.pango.out
      pkgs.harfbuzz
      pkgs.graphene
      pkgs.gobject-introspection
    ];
    scripts.dev-test-compositors.exec = ''
      set -euo pipefail
      dev-native-env-check
      python3 tests/compositors.py "$@"
    '';
    scripts.dev-test-gnome.exec = ''
      set -euo pipefail
      bash tests/gnome/run.sh
      python3 tests/compositor_gnome.py "$@"
    '';
    scripts.dev-native-env-check.exec = ''
      set -euo pipefail
      for tool in sway swaybg wtype wl-copy wl-paste firefox chromium nautilus grim dbus-run-session gdbus Xvfb xclip xdotool niri mango labwc wayfire gnome-shell mutter kwin_wayland plasmashell bwrap gjs wayland-info; do
        command -v "$tool" > /dev/null
      done
      test -x "$PANTRY_TEST_AT_SPI_LAUNCHER"
      test -f "$PANTRY_TEST_MESA/share/glvnd/egl_vendor.d/50_mesa.json"
      test -x "$PANTRY_TEST_KACTIVITYMANAGERD"
      test -x "$PANTRY_TEST_VM_QEMU"
      test -f "$PANTRY_TEST_VM_KERNEL/bzImage"
      python3 -c 'import Xlib, PIL, dbus_next'
    '';
    enterTest = "dev-native-env-check";
  };

}
