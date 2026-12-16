{ lib
, python3Packages
, ffmpeg-headless
, fontconfig
, dejavu_fonts
, qt6
, withGui ? true
}:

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
    "--set-default" "LCONNECT_FONT" "${dejavu_fonts}/share/fonts/truetype/DejaVuSans.ttf"
    "--set-default" "LCONNECT_FONT_BOLD" "${dejavu_fonts}/share/fonts/truetype/DejaVuSans-Bold.ttf"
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
