# LConnect in Rust: plan

This branch (`rust`) holds a Rust rewrite of LConnect in `rust/`, next to the
Python code, which stays as it is on `main`. The Rust build is meant to drop in
for the Python one: same config files, same socket, same CLI and JSON output,
same NixOS module options.

## Crate layout

One crate, `rust/`, with a library and two binaries:

```
rust/
  Cargo.toml            features: gui (default), lets the headless build skip the GUI
  src/lib.rs
  src/ids.rs            USB ids and screen models              (ids.py)
  src/usbio.rs          claimed interface + locked transfers   (usbio.py)
  src/proto/crypto.rs   DES header builder, CRC16              (proto/crypto.py)
  src/proto/tinyuz.rs   tinyuz encoder + reference decoder     (proto/tinyuz.py)
  src/devices/wireless.rs  TX/RX dongles, RF frames, records   (devices/wireless.py)
  src/devices/lcd.rs       HydroShift II / 8.8" panels         (devices/lcd.py)
  src/devices/led_ring.rs  8.8" ARGB frame                     (devices/led_ring.py)
  src/devices/thermalright.rs  MC-3 Digital                    (devices/thermalright.py)
  src/config.rs         JSON config, defaults, merge           (config.py)
  src/effects.rs        RGB effects                            (effects.py)
  src/sensors.rs        hwmon, /proc, nvidia-smi, SMBIOS       (sensors.py)
  src/openrgb.rs        OpenRGB SDK client                     (openrgb_bridge.py)
  src/layout.rs         LCD modules                            (layout.py)
  src/render.rs         LCD sources: dashboard, clock, image, GIF, video (render.py)
  src/draw.rs           anti-aliased drawing + text on an RGBA canvas (replaces PIL)
  src/ipc.rs            newline JSON over a Unix socket        (ipc.py)
  src/service.rs        the daemon                             (service.py)
  src/bin/lconnect.rs   CLI                                    (cli.py)
  src/gui/...           the app                                (gui/*.py)
```

## Libraries

| Need | Crate | Why |
|---|---|---|
| USB | `rusb` (libusb) | Same backend pyusb uses, so the dongles and panels see the same transfers (interrupt vs bulk picked from the descriptor, kernel driver detach, no SET_INTERFACE) |
| DES header | `des` + `cbc` | DES-CBC with key = IV = `slv3tuzx`, PKCS#7 |
| JSON | `serde_json` (`Value`) | The config is a free-form dict; keeping it as JSON values keeps unknown keys and the exact file format |
| Images | `image` | JPEG encode for the panels, PNG, GIF decoding, resizing |
| Drawing | `tiny-skia` | Anti-aliased arcs, rounded bars, lines, text outlines (the 4x supersampling PIL needed isn't) |
| Text | `ab_glyph` | TrueType/OTF glyph outlines and metrics; fonts found like now (`LCONNECT_FONT*`, `LCONNECT_FONT_DIRS`, `fc-match`) |
| Video | `ffmpeg` subprocess | Same as now |
| OpenRGB | own client (~300 lines) | The SDK protocol is small; avoids pulling an async runtime |
| CLI | `clap` | Same commands, flags and help |
| Time | `chrono` | strftime clock formats |
| GUI | `eframe`/`egui` | See below |

## IPC

Unchanged: newline-delimited JSON over the same Unix socket paths
(`$LCONNECT_SOCKET`, `$XDG_RUNTIME_DIR/lconnect.sock`, `/run/lconnect/lconnect.sock`,
`/tmp/lconnect-<uid>.sock`), mode 0660. Commands: `ping`, `status`,
`get_config`, `set_config`, `sensors`, `reapply_lighting`. Because the
protocol is the same, the Rust CLI can talk to the Python daemon and the
Python GUI to the Rust daemon, which makes side-by-side testing easy.

## GUI toolkit

Default: **egui** (via `eframe`). It's pure Rust (no Qt to build), runs on
Wayland and X11, follows the desktop's light/dark setting, and draws custom
widgets (the fan curve editor, the LCD layout editor with drag/resize) with
little code. It can be themed with the current colours, but it won't be a
pixel match for the Qt stylesheet (different fonts, spacing and widgets).
Alternatives if the look matters more: Slint (closer to a styled desktop app,
more boilerplate) or Qt through cxx-qt (same look, much heavier build).

## Order of work

1. Protocols and daemon (this is what touches the hardware). Unit tests ported
   from `tests/` with the same vectors.
2. CLI with the same commands and `--json` output.
3. Nix: `packages.lconnect-rs` (and `-headless`), and the NixOS module takes
   either package with the same options, so switching is a change of
   `services.lconnect.package` or of the flake input.
4. GUI pages: Overview, Cooling, Lighting, Screens (with the layout editor),
   RAM cooler, Settings.

## Compatibility notes

- Config, `gui.json` and `thermalright.json` keep their formats and paths.
- Effect frames are the same maths, so the colours are the same. Twinkle uses
  a different (deterministic) random generator than Python's, so its sparkle
  pattern differs; tinyuz output may differ byte-wise (the firmware only cares
  that it decodes), so a switch re-uploads each fan effect once.

## Status

- [x] 1. Protocols, devices, sensors, effects, OpenRGB, socket, LCD drawing and
      the daemon. LCD renders compared side by side with the Python output.
- [x] 2. CLI: `daemon`, `gui`, `status [--json]`, `fan`, `light`, `screen`,
      `mc3` (`ram-cooler`), `memory-info`, `config`, `diag`.
- [x] 3. Nix: `packages.lconnect-rs` (with the app) and
      `packages.lconnect-rs-headless`. `nix/module.nix` is unchanged and runs
      either package.
- [x] 4. GUI in egui: Overview, Cooling (fan groups, curve editor, presets),
      Lighting, Screens (with the LCD layout editor), RAM cooler, Settings
      (OpenRGB, temperature sources, theme, service). Checked page by page
      against the Qt app with a fake daemon; not yet run on real hardware.
      No tray icon (egui has none). The flake's default package stays the
      Python one until the Rust build has been tried on the hardware.

## Trying it next to the Python build

The Rust CLI talks to the running Python daemon, so this is safe at any time:

    nix run github:xdabhi/LConnect/rust#rs-cli -- status
    nix run github:xdabhi/LConnect/rust#rs        # the egui app, against the running daemon

To run the Rust daemon on the hardware, stop the Python one first (only one
process can hold the USB devices), then run it in a terminal and use either
CLI or the Python GUI against it:

    sudo systemctl stop lconnect
    LCONNECT_SOCKET=/run/user/$UID/lconnect-rs.sock nix run github:xdabhi/LConnect/rust#rs-cli -- daemon
    LCONNECT_SOCKET=/run/user/$UID/lconnect-rs.sock lconnect status   # in another terminal
    sudo systemctl start lconnect      # back to Python afterwards

The terminal daemon runs as your user, so it needs the udev rules the module
installs (it has them once the Python package is installed through the module).

To switch the system service over (no other change needed):

    inputs.lconnect.url = "github:xdabhi/LConnect/rust";
    services.lconnect.package = inputs.lconnect.packages.${pkgs.system}.lconnect-rs;
