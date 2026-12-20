# LConnect on Windows

The Rust build runs on Windows 10 and 11 and replaces L-Connect 3, NZXT CAM and
Thermalright's TRCC with one small background program.

## What's in the zip

| File | What it is |
|---|---|
| `lconnect-gui.exe` | The app window. `lconnect-gui.exe --tray` is the background mode. |
| `lconnect.exe` | The command line (`status`, `fan`, `light`, `screen`, `mc3`, `diag`, `autostart`...). |
| `fonts\` | DejaVu Sans and JetBrains Mono Nerd Font for the AIO screen. |

No installer and no drivers. Unzip anywhere, for example `%LOCALAPPDATA%\LConnect`.

## First start

1. Quit L-Connect 3, NZXT CAM and TRCC, including their tray icons, and stop them
   starting with Windows (Task Manager > Startup apps). Two programs talking to the
   same controller at once give flickering lights and wrong fan speeds.
2. Double-click `lconnect-gui.exe`. If it says the daemon isn't running, press
   **Start daemon**. That starts the background mode (an LConnect icon appears in
   the notification area) and the window connects to it.
3. Settings > Service > **Start with Windows** makes the background mode start at
   sign-in. The same switch is in the tray icon's menu, or run
   `lconnect autostart on`. It writes one value under
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; no admin rights.

Closing the window ends the window's process. Fans, curves, lighting and the AIO
screen keep running in the background process. Use the tray icon's **Quit** to stop
everything.

## How it is light

* One background process, no window, no browser engine, no .NET. It wakes once a
  second for fan curves and every five seconds to look for new devices; lighting
  is uploaded to the devices once and only streamed when an effect is animated.
* The window (egui on OpenGL) only exists while it is open.
* GPU readings come from NVML (`nvml.dll`, part of the NVIDIA driver) instead of
  starting `nvidia-smi` every few seconds.

## Where things are

* Settings: `%APPDATA%\lconnect\config.json` (same format as on Linux, so you can
  copy your Linux `~/.config/lconnect/config.json` over).
* Log of the background mode: `%LOCALAPPDATA%\lconnect\lconnect.log`.
* The window and CLI talk to the daemon over the named pipe
  `\\.\pipe\lconnect-<your user name>`.

## Devices

| Device | How Windows reaches it |
|---|---|
| NZXT N7 B850 board RGB (1e71:2026) | HID, built in |
| Thermalright MC-3 RAM cooler (0416:8001) | HID, built in |
| Lian Li SL/CL wireless dongles (0416:8040/8041) | HID if the dongle is a HID device, otherwise libusb (see below). Not tested yet. |
| HydroShift II LCD (1cbe:a034) | HID if it is one, otherwise libusb, which needs WinUSB (or libusbK) on the screen's interface. Not tested yet. |
| RAM lighting (ADATA XPG, ENE) | OpenRGB's SDK server, as on Linux |

If `lconnect diag` says a device "isn't a HID device, so Windows needs the WinUSB
driver", that controller has no driver LConnect can use yet. Zadig can put WinUSB on
it, but that also stops L-Connect 3 from seeing it, so try that only once you're
happy to leave L-Connect behind.

### RAM lighting

Windows only lets programs with a kernel driver talk to the RAM's lighting chip, and
LConnect deliberately ships none. Two choices:

* Set the colour once in OpenRGB and save it to the RAM ("Save To Device"). The RAM
  keeps it with no program running.
* Or keep OpenRGB running with its SDK server on (Settings > SDK Server > Start, or
  `OpenRGB.exe --server --startminimized`) and pick the RAM in LConnect as on Linux.

## Sensors

| Reading | Source on Windows |
|---|---|
| GPU temperature and load | NVML (NVIDIA driver) |
| Liquid temperature, pump and fan speeds | The AIO and fans themselves |
| CPU load, clock, RAM used | Windows counters |
| RAM speed | SMBIOS (no admin needed) |
| CPU temperature | The ACPI thermal zone. Windows has no driver-free way to read the Ryzen's own sensor, and on some boards this zone is a fixed number. For fan curves, the liquid temperature is the better source for the radiator fans and pump. |
| RAM temperature | Not available without a driver |

## Video backgrounds on the AIO screen

Video needs `ffmpeg.exe` on the PATH, as on Linux (for example `winget install
Gyan.FFmpeg`). Pictures, GIFs and the dashboard layouts need nothing extra.

## Building it yourself

From Linux (what the release zip uses):

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64       # or: nix shell nixpkgs#pkgsCross.mingwW64.stdenv.cc
cd rust
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  cargo build --release --target x86_64-pc-windows-gnu
```

On Windows with the Rust toolchain installed, `cargo build --release` in `rust\`
works too.
