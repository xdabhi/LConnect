# LConnect

A Linux replacement for Lian Li **L-Connect 3**. It controls:

- **Wireless UNI FANs** (CL, SL, TL, SL-INF and others) through the L-Wireless TX/RX dongles. It sets fan curves and fixed speeds and uploads RGB effects.
- The **HydroShift II LCD** AIO: it controls the pump and fans, reads the coolant temperature, drives the 480×480 LCD and lights the pump ring.
- The **8.8" Universal Screen** (1920×480) and its ARGB frame.
- **Everything else RGB** (RAM, motherboard, GPU, keyboard, mouse, etc.) through the [OpenRGB](https://openrgb.org) SDK server. One effect can sync your whole PC.

It has three parts: a background daemon that owns the USB devices, a Qt control panel and a `lconnect` CLI. It's packaged as a Nix flake with a NixOS module and comes with an installer for every other distro.

> **Status: early, and not yet tested on real hardware.** The USB protocols come from the reverse-engineering work in
> [sgtaziz/lian-li-linux](https://github.com/sgtaziz/lian-li-linux) (MIT). Unit tests cover the wire formats against that work and the real tinyuz decoder.
> Please open an issue with the output of `lconnect diag` if something misbehaves.

## Features

| | |
|---|---|
| Fans | Per-group curves (CPU, GPU, coolant or any hwmon sensor), fixed speed, or hardware default. Temperature smoothing; fans go to 100 % if a sensor fails |
| Pump | Curve or fixed speed, mapped onto the HydroShift II's RPM tables (Circle 1600–2500 rpm, Square 1600–3200 rpm) |
| LCDs | Sensor dashboard, clock, image, animated GIF, video (ffmpeg) and text. Rotation, brightness and colours are configurable |
| RGB | Static, breathing, colour cycle, rainbow, rainbow wave, spin, meteor, wave, twinkle and gradient. Effects can be global or per device. Wireless fans play the effect loop on their own once it's uploaded |
| OpenRGB | The OpenRGB devices you pick (RAM, keyboard, GPU...) appear in the Lighting page and can follow the global effect |
| RAM cooler | Thermalright MC-3 Digital (USB 0416:8001): TRCC's colour modes, brightness, and the four-digit display showing memory temperature, speed or GB used, or cycling through them |
| App | Dark and light themes; by default the window follows your desktop's light/dark preference |

## Install

### Windows

The Rust build (`rust/`) also runs on Windows 10/11 as one light background program with a tray icon, in place of L-Connect 3, NZXT CAM and TRCC. See [rust/WINDOWS.md](rust/WINDOWS.md).

### NixOS (flake)

```nix
# flake.nix
{
  inputs.lconnect.url = "github:xdabhi/LConnect";

  outputs = { nixpkgs, lconnect, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        lconnect.nixosModules.default
        {
          services.lconnect = {
            enable = true;
            user = "yourname";   # daemon runs as you and reads ~/.config/lconnect
            openrgb = true;      # also enables services.hardware.openrgb
            openrgbDevices = [ "type:ram" ];  # only these OpenRGB devices follow LConnect
          };
        }
      ];
    };
  };
}
```

After `nixos-rebuild switch`, log out and back in once so the new `lconnect` group applies. Then open **LConnect** from your menu or run `lconnect-gui`.
The daemon is a system service, so fan control starts at boot. To try the app without installing it, run `nix run github:xdabhi/LConnect`.

### Any other distro

```sh
curl -fsSL https://raw.githubusercontent.com/xdabhi/LConnect/main/install.sh | bash
```

The script:

- installs the app into a private venv (`~/.local/share/lconnect`)
- adds the udev rules and an `lconnect` group (this part uses sudo)
- enables a systemd user service, and can optionally start it at boot with lingering

It needs Python ≥ 3.10, git and libusb. ffmpeg is optional and only needed for video. To remove the app, run `install.sh --uninstall`.

To install manually, run `pip install "lconnect[gui] @ git+https://github.com/xdabhi/LConnect"`. Then copy `packaging/udev/60-lconnect.rules` to `/etc/udev/rules.d/` and run `lconnect daemon`.

## First-time hardware notes

- **Wireless fans must be bound to your dongle once in L-Connect 3** (Windows, or a Windows VM with both dongles passed through). LConnect doesn't do pairing yet. Fans bound to a different dongle show up in the Overview page as "bound to another dongle".
- **HydroShift II LCD-C bound wirelessly:** the daemon drives the pump, fans and ring over RF, and the LCD is still fed over its USB cable. When the AIO isn't bound, everything goes over USB.
- **Close TRCC or the TRCC Linux port before starting LConnect** if you use the Thermalright MC-3: only one program can drive it.
- **Close other software that grabs the devices.** A device can only be claimed by one program at a time. OpenRGB's only overlap with LConnect is its "Lian Li Universal Screen" driver for the 8.8" ARGB frame. The NixOS module switches that driver off for you (`openrgbDisabledDetectors`); on other distros untick it in OpenRGB → Settings → Supported devices.

## Choosing OpenRGB devices

LConnect only touches the OpenRGB devices you pick; nothing is selected until you do. Tick them in **Settings → Devices LConnect controls**, or list them in the config (`"openrgb": {"devices": [...]}`) or in the NixOS option `services.lconnect.openrgbDevices`. An entry can be:

- a device type: `type:ram` (OpenRGB calls it `dram`), `type:keyboard`, `type:mouse`, `type:gpu`, `type:motherboard`...
- a device id from `lconnect status`, like `openrgb:Corsair K70`
- an exact OpenRGB device name

A list saved from the GUI takes precedence over the NixOS option. Devices you don't pick keep whatever OpenRGB (or its profile) gives them.

### Motherboard headers (zones)

OpenRGB shows a motherboard as one device with a zone per header. In LConnect each zone can take its own effect and brightness (Lighting → the device → Zone), so you can dim one ARGB strip and leave the rest alone. OpenRGB can't tell how many LEDs a plain ARGB strip has, so those headers start at 0 LEDs: set the count in the Zone's LEDs field (or `lconnect zone-size DEVICE "ZONE" N`); LConnect sends it to OpenRGB again whenever OpenRGB restarts. The counts live under `zone_sizes` in the config. `lconnect zones` lists the zones.

**NZXT N7 B850:** LConnect drives this board's RGB controller (USB `1e71:2026`) itself; OpenRGB 1.1 doesn't know it, and its NZXT driver speaks an older protocol this chip ignores. It shows up in Lighting as "NZXT N7 B850 RGB" with zones Channel 1 to 6. Channels start at 0 LEDs and LConnect doesn't touch them until you set a count (NZXT CAM uses 96 for a 12-strip ARGB sleeve; up to 169).
- If a panel was switched to **desktop (virtual monitor) mode** in L-Connect, power-cycle it to return to normal mode.

## Using it

The GUI has six pages: **Overview** (sensors and devices), **Cooling** (a table of fan groups with live temperature and speed, and a speed profile editor with a drag-and-drop curve for the selected group), **Lighting** (effects with a live preview), **Screens** (LCD content with a preview), **RAM cooler** (Thermalright MC-3 Digital) and **Settings** (OpenRGB, temperature sources and the theme).

### Dark and light theme

Settings → Appearance picks **Follow the desktop**, **Dark** or **Light**. The choice applies straight away and is saved in `~/.config/lconnect/gui.json` (not in `config.json`, so a NixOS-managed config isn't touched). `LCONNECT_THEME=dark|light|system` overrides it for one run.

To follow the desktop, LConnect asks Qt, then the XDG desktop portal (`org.freedesktop.appearance color-scheme`), then `$GTK_THEME` and GNOME's `color-scheme`/`gtk-theme` settings. If none of them say, it stays dark. On a Hyprland or other wlroots desktop the simplest way to say "dark" is through home-manager, with `xdg-desktop-portal-gtk` running:

```nix
dconf.settings."org/gnome/desktop/interface".color-scheme = "prefer-dark";
```

The CLI talks to the same daemon:

```sh
lconnect status                          # devices, RPMs, temperatures
lconnect fan all Balanced                # use a curve on every fan group
lconnect fan <id> 60                     # fixed 60 %
lconnect fan <aio-id> 90 --pump          # pump speed
lconnect light all rainbow_wave -s 40
lconnect light <id> static -c '#00e5ff'
lconnect screen <lcd-id> gif ~/Pictures/loop.gif
lconnect screen <lcd-id> sensors
lconnect screen <lcd-id> sensors --layout ink_panels --background ~/Videos/ink.mp4 --dim 20 --font jetbrains
lconnect mc3 all --mode rainbow --show temp
lconnect mc3 all --mode static -c '#00ffff' -b 70 --circulate 3
lconnect diag --test-pattern             # probe hardware directly (stop the daemon first)
```

### Thermalright MC-3 Digital

The RAM cooler's page offers the same choices as Thermalright's TRCC: **Mode** (follow LConnect's lighting, monochrome, monochrome breathe, colour cycle, rainbow, by memory temperature, by memory load, off), a colour with TRCC's eight swatches, brightness, and what the four digits show: **Temp** (°C or °F), **Speed** (MT/s) or **Used** (GB), or all three in turn every few seconds. The CLI equivalent is `lconnect mc3 <id|all> [--mode M] [-c COLOR] [-b 0-100] [--show temp|speed|used] [--circulate SECONDS] [--unit C|F]`. Settings live under `"thermalright"` in the config, per device id or `"*"`.

- **Memory temperature** comes from the DIMMs' SPD hub sensors (`spd5118` on DDR5, `jc42` on DDR4). The NixOS module loads both (`services.lconnect.memorySensors`, on by default). Run `lconnect diag` to see what it reads; if nothing shows up, your board's SMBus driver may not expose the sensors.
- **Memory speed** comes from the SMBIOS tables, which only root can read. The NixOS service writes it to `/run/lconnect/memory.json` before the daemon starts (`lconnect memory-info --write …`); elsewhere run that once as root.
- The cooler answers its "which model are you" question only once after power-on, so LConnect remembers the answer in `~/.local/state/lconnect/thermalright.json`. If it never got one, it assumes an MC-3. Set `"model": "mc3"` for the device to force it.

### LCD layouts

In sensors mode each piece of the screen is a module that you can move. On the **Screens** page, drag a module on the preview to place it (it snaps to the edges, the centre and other modules; hold Alt to place freely), scroll over it to resize, or type exact numbers in the panel beside it. Arrow keys nudge the selected module by one pixel, Shift+arrow by ten. **Add…** adds a gauge, readout, bar, clock, text or divider line, and **Start from…** loads a preset. The background can be a picture, an animated GIF or a video, with a slider to darken it so the text stays readable. **Font** sets the font for the whole layout (the Nix package ships JetBrains Mono Nerd Font); each module can override it and turn on **Bold** and **Italic**. Gauges have a **Ring** thickness, where Auto follows the style.

A screen without a `modules` list keeps the classic layout (one big gauge with up to three small readouts), so existing configs look the same. A custom layout is stored in the screen's config:

```json
"modules": [
  {"type": "value", "metric": "cpu_temp", "x": 0.5, "y": 0.2, "anchor": "mm", "size": 0.12, "label": "CPU"},
  {"type": "bar", "metric": "gpu_load", "x": 0.05, "y": 0.9, "anchor": "lb", "size": 0.03, "width": 0.9}
],
"bg_path": "/home/me/Videos/ink.mp4",
"bg_dim": 20,
"font": "jetbrains"
```

- `x`, `y`: where the module's anchor point sits, as a fraction of the screen width and height (0 to 1).
- `anchor`: which point of the module that is: `l`/`m`/`r` then `t`/`m`/`b`, so `lt` is the top-left corner and `mm` the centre.
- `size`: height as a fraction of the screen height (gauges, text and clocks scale from it); `width` sets a bar's or line's length.
- Types and styles: `gauge` (`hero`, `tile`), `value` (`stack`, `above`, `inline`), `bar`, `clock` (`digital` with a strftime `format`, `analog`), `text`, `line` (`v`, `h`).
- `font`: `jetbrains`, `sans` or any installed font family; empty means the screen's `font`. `italic` and `bold` pick the face.
- `ring`: gauge ring thickness as a fraction of the gauge's diameter (default 0.07 for `hero`, 0.105 for `tile`).
- Optional: `label`, `show_label`, `show_unit`, `uppercase`, `color`, `label_color`, `unit_color`, `accent`, `track`, `label_size`, `shadow`, `shadow_color`, `warn_above` with `warn_color`.

Presets: `classic`, `ink_panels`, `top_stats`, `corner_clock`. `--layout` also takes a JSON file holding a module list (or an object with `modules`), and `--background ''` removes the background.

Config lives in `~/.config/lconnect/config.json` and is plain JSON. The daemon reloads it on `SIGHUP`.

## How it works

```
lconnect-gui / lconnect CLI ──JSON over a Unix socket──▶ lconnect daemon
                                                       ├─ wireless.py  TX/RX dongles (RF frames, discovery, PWM, RGB loops)
                                                       ├─ lcd.py       HydroShift II / 8.8" panels (DES-wrapped JPEG frames, 0xFA/0xFB pump control)
                                                       ├─ led_ring.py  8.8" ARGB frame
                                                       ├─ openrgb_bridge.py  OpenRGB SDK client
                                                       └─ sensors, curves, effects, LCD renderer
```

RGB animations sent to wireless fans are compressed with a pure-Python [tinyuz](https://github.com/sisong/tinyuz) encoder (`lconnect/proto/tinyuz.py`). The tests check it against the upstream encoder's output.

## Development

```sh
nix develop          # or: pip install -e ".[gui,test]"
pytest -q
python -m lconnect daemon -v
```

## Credits and license

MIT. The protocol knowledge comes from [sgtaziz/lian-li-linux](https://github.com/sgtaziz/lian-li-linux) (MIT). The tinyuz format is by housisong (MIT). The Thermalright LED protocol notes come from the [TRCC Linux port](https://github.com/Lexonight1/thermalright-trcc-linux)'s protocol documentation; LConnect's implementation is its own code.
LConnect isn't affiliated with Lian Li Industrial Co., Ltd. or Thermalright.
