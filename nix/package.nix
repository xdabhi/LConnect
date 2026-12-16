{ lib
, python3Packages
, ffmpeg-headless
, fontconfig
, dejavu_fonts
, nerd-fonts
, runCommand
, qt6
, withGui ? true
}:

let
  # Only the four JetBrains Mono faces the LCD uses, so the package doesn't
  # pull the whole Nerd Font family (over 200 MB) into its closure.
  lcdFonts = runCommand "lconnect-lcd-fonts" { } ''
    mkdir -p $out
    for style in Regular Bold Italic BoldItalic; do
      cp ${nerd-fonts.jetbrains-mono}/share/fonts/truetype/NerdFonts/JetBrainsMono/JetBrainsMonoNerdFont-$style.ttf $out/
    done
  '';
  dejavu = "${dejavu_fonts}/share/fonts/truetype";
in
python3Packages.buildPythonApplication {
  pname = "lconnect";
  version = "0.1.0";
  pyproject = true;
  src = lib.cleanSource ../.;

  build-system = [ python3Packages.setuptools ];

  dependencies = with python3Packages; [
    pyusb
    pycryptodome
    pillow
    psutil
    openrgb-python
  ] ++ lib.optionals withGui [ pyside6 ];

  nativeBuildInputs = lib.optionals withGui [ qt6.wrapQtAppsHook ];
  buildInputs = lib.optionals withGui [ qt6.qtbase qt6.qtwayland ];
  dontWrapQtApps = true;

  nativeCheckInputs = [ python3Packages.pytestCheckHook ];

  # One list element per word: makeWrapper (and the binary wrapper that
  # wrapQtAppsHook switches to) do not word-split their arguments.
  makeWrapperArgs = [
    "--prefix" "PATH" ":" (lib.makeBinPath [ ffmpeg-headless fontconfig ])
    "--set-default" "LCONNECT_FONT" "${dejavu}/DejaVuSans.ttf"
    "--set-default" "LCONNECT_FONT_BOLD" "${dejavu}/DejaVuSans-Bold.ttf"
    "--set-default" "LCONNECT_FONT_ITALIC" "${dejavu}/DejaVuSans-Oblique.ttf"
    "--set-default" "LCONNECT_FONT_BOLD_ITALIC" "${dejavu}/DejaVuSans-BoldOblique.ttf"
    "--prefix" "LCONNECT_FONT_DIRS" ":" "${lcdFonts}"
  ];

  preFixup = lib.optionalString withGui ''
    makeWrapperArgs+=("''${qtWrapperArgs[@]}")
  '';

  postInstall = ''
    install -Dm644 packaging/udev/60-lconnect.rules $out/lib/udev/rules.d/60-lconnect.rules
    install -Dm644 packaging/lconnect.desktop $out/share/applications/lconnect.desktop
    install -Dm644 packaging/lconnect.svg $out/share/icons/hicolor/scalable/apps/lconnect.svg
    install -Dm644 packaging/systemd/lconnect.service $out/lib/systemd/user/lconnect.service
    substituteInPlace $out/lib/systemd/user/lconnect.service --replace-fail "@BIN@" "$out/bin/lconnect"
  '';

  meta = {
    description = "Lian Li L-Connect 3 replacement for Linux (wireless fans, HydroShift II LCD, 8.8\" screen, OpenRGB)";
    homepage = "https://github.com/xdabhi/LConnect";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
    mainProgram = "lconnect";
  };
}
