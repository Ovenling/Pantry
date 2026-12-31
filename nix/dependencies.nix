{ pkgs }: {
  runtimeLibraries = with pkgs; [
    wayland
    libxkbcommon
    libx11
    libxcb
    libxcursor
    libxi
    libxrandr
    libxrender
    libxfixes
    libGL
    libglvnd
    fontconfig
    libavif
  ];
  nativeBuildInputs = [ pkgs.pkg-config ];
}
