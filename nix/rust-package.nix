# The Rust port (rust/).  Same binary names, files and service layout as the
# Python package, so nix/module.nix runs either one:
#   services.lconnect.package = lconnect.packages.${system}.lconnect-rs;
{ lib
, rustPlatform
, pkg-config
, makeWrapper
, libusb1
, ffmpeg-headless
, fontconfig
, dejavu_fonts
, nerd-fonts
, runCommand
, withGui ? false # the app's screens aren't ported yet
}:

let
  # Only the four JetBrains Mono faces the LCD uses (see nix/package.nix).
  lcdFonts = runCommand "lconnect-lcd-fonts" { } ''
    mkdir -p $out
    for style in Regular Bold Italic BoldItalic; do
      cp ${nerd-fonts.jetbrains-mono}/share/fonts/truetype/NerdFonts/JetBrainsMono/JetBrainsMonoNerdFont-$style.ttf $out/
    done
  '';
  dejavu = "${dejavu_fonts}/share/fonts/truetype";
  fontEnv = {
    LCONNECT_FONT = "${dejavu}/DejaVuSans.ttf";
    LCONNECT_FONT_BOLD = "${dejavu}/DejaVuSans-Bold.ttf";
    LCONNECT_FONT_ITALIC = "${dejavu}/DejaVuSans-Oblique.ttf";
    LCONNECT_FONT_BOLD_ITALIC = "${dejavu}/DejaVuSans-BoldOblique.ttf";
  };
  cargoToml = lib.importTOML ../rust/Cargo.toml;
in
rustPlatform.buildRustPackage (fontEnv // {
  pname = "lconnect-rs";
  inherit (cargoToml.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../rust/Cargo.toml
      ../rust/Cargo.lock
      ../rust/src
      ../rust/examples
      ../rust/tests
      ../packaging
    ];
  };
  cargoRoot = "rust";
  buildAndTestSubdir = "rust";
  cargoLock.lockFile = ../rust/Cargo.lock;

  buildNoDefaultFeatures = !withGui;
  cargoTestFlags = [ "--lib" ];

  nativeBuildInputs = [ pkg-config makeWrapper ];
  buildInputs = [ libusb1 ];

  # The tests draw LCD frames, so they need the fonts too.
  LCONNECT_FONT_DIRS = "${lcdFonts}";

  postInstall = ''
    wrapProgram $out/bin/lconnect \
      --prefix PATH : ${lib.makeBinPath [ ffmpeg-headless fontconfig ]} \
      ${lib.concatStringsSep " " (lib.mapAttrsToList (k: v: "--set-default ${k} ${v}") fontEnv)} \
      --prefix LCONNECT_FONT_DIRS : ${lcdFonts}
    install -Dm644 packaging/udev/60-lconnect.rules $out/lib/udev/rules.d/60-lconnect.rules
    install -Dm644 packaging/systemd/lconnect.service $out/lib/systemd/user/lconnect.service
    substituteInPlace $out/lib/systemd/user/lconnect.service --replace-fail "@BIN@" "$out/bin/lconnect"
  '' + lib.optionalString withGui ''
    install -Dm644 packaging/lconnect.desktop $out/share/applications/lconnect.desktop
    install -Dm644 packaging/lconnect.svg $out/share/icons/hicolor/scalable/apps/lconnect.svg
  '';

  meta = {
    description = "Lian Li L-Connect 3 replacement for Linux, Rust port (wireless fans, HydroShift II LCD, 8.8\" screen, OpenRGB)";
    homepage = "https://github.com/xdabhi/LConnect";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
    mainProgram = "lconnect";
  };
})
