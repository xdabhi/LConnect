# LConnect on Windows

The Rust build runs on Windows 10 and 11 and replaces L-Connect 3, NZXT CAM and
Thermalright's TRCC with one small background program.

## What's in the zip

| File | What it is |
|---|---|
| `lconnect-gui.exe` | The app window. `lconnect-gui.exe --tray` is the background mode. |
| `lconnect.exe` | The command line (`status`, `fan`, `light`, `screen`, `mc3`, `diag`, `autostart`...). |
| `fonts\` | DejaVu Sans and JetBrains Mono Nerd Font for the AIO screen. |
| `pawnio\` | Two signed PawnIO modules for the CPU and RAM temperatures (see below). |

No installer and no drivers. Unzip anywhere, for example `%LOCALAPPDATA%\LConnect`.

## First start

1. Quit L-Connect 3, NZXT CAM and TRCC, including their tray icons, and stop them
   starting with Windows (Task Manager > Startup apps). Two programs talking to the
   same controller at once give flickering lights and wrong fan speeds.
   L-Connect 3 also leaves two Windows services running that keep using the fan
   dongles and the HydroShift. In a Command Prompt opened as administrator:

   ```
   sc stop LConnectServiceWatcher
   sc stop LConnectService
   sc config LConnectServiceWatcher start= disabled
   sc config LConnectService start= disabled
   ```

   The watcher goes first because it restarts the service. To undo, run the two
   `sc config` lines with `start= auto`, or reinstall L-Connect 3.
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

* Settings: `%APPDATA%\lconnect\config.json`, the same format as on Linux. With
  LConnect quit, copy your Linux `~/.config/lconnect/config.json` there to get the
  same curves, colours and screen layouts. The default for a fresh config is a
  rainbow wave on everything, which LConnect streams to OpenRGB devices such as the
  RAM many times a second; pick Static for them if they flicker.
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
LConnect deliberately ships none, so the RAM goes through OpenRGB as on Linux. On
Windows LConnect picks the RAM from OpenRGB by itself (`type:ram`) unless
`openrgb.devices` in the config says otherwise.

1. Install OpenRGB 1.0 or newer: the normal installer (it lands in
   `C:\Program Files\OpenRGB`), or unzip OpenRGB's portable Windows zip into the
   `OpenRGB` folder next to `lconnect.exe`, so that `OpenRGB\OpenRGB.exe` sits
   beside LConnect. LConnect looks there first. OpenRGB uses the PawnIO driver
   for the RAM; its installer adds it.
2. Open OpenRGB once and check that both RAM sticks are listed, then close it and
   untick its own Start at login if you set it.
3. That's it: when LConnect needs the RAM and no OpenRGB server answers, it starts
   OpenRGB itself as a hidden server (no window, no tray icon) and stops it again
   when LConnect quits. Run LConnect as administrator (see below) so that OpenRGB
   can reach the RAM. An OpenRGB you start yourself with its server on is used
   instead. `"openrgb": {"launch": false}` in the config turns this off, and
   `"path": "D:\\Tools\\OpenRGB\\OpenRGB.exe"` points at another install.

If you only want one fixed colour, set it in OpenRGB, press Save To Device, and close
OpenRGB: the RAM keeps the colour with nothing running.

### When a device is missing

1. Quit LConnect from its tray icon (it holds the devices while it runs).
2. In the LConnect folder, run `lconnect.exe diag` in a terminal and keep the output.
   It lists other programs and services that may still hold the devices, how
   Windows exposes each device, and the exact error for each one.
3. Start LConnect again.

## Sensors

| Reading | Source on Windows |
|---|---|
| GPU temperature and load | NVML (NVIDIA driver) |
| Liquid temperature, pump and fan speeds | The AIO and fans themselves |
| CPU load, clock, RAM used | Windows counters |
| RAM speed | SMBIOS (no admin needed) |
| CPU temperature | The Ryzen's own sensor (Tctl) through PawnIO, when LConnect runs as administrator. Otherwise the ACPI thermal zone, which many boards don't have or report as a fixed number. |
| RAM temperature | The DDR5 modules' own sensors (SPD5118) over the SMBus through PawnIO, when LConnect runs as administrator. Shared safely with OpenRGB. |

### CPU and RAM temperatures (PawnIO, administrator)

Windows only gives these to programs that use a kernel driver. LConnect uses
PawnIO, the signed driver OpenRGB installs for RAM lighting (LibreHardwareMonitor
and FanControl use it too), with the two modules in the `pawnio` folder. PawnIO only
works for programs running as administrator, so:

1. Make sure PawnIO is installed (it is if OpenRGB lists your RAM).
2. Quit LConnect from the tray, right-click `lconnect-gui.exe` > Run as
   administrator, and press Start daemon.
3. Settings > Service > **Start with Windows** while running as administrator
   creates a Task Scheduler task ("LConnect") that starts the background mode as
   administrator at sign-in, with no UAC prompt. Started without admin rights, the
   same button uses the normal Run key instead, without temperatures.

The window and the CLI don't need admin rights to talk to an elevated background
mode. Without PawnIO or admin rights, the Cooling page says why the CPU temperature
is missing; fan groups that follow CPU then run at full speed for safety, so pick
Coolant or GPU for them.

Intel CPUs aren't covered yet (only AMD Ryzen).

## Video backgrounds on the AIO screen

Video needs ffmpeg, as on Linux: `winget install Gyan.FFmpeg`, or put `ffmpeg.exe`
next to `lconnect.exe`. LConnect also finds it in winget's folder without a
restart. Pictures, GIFs and the dashboard layouts need nothing extra. Without
ffmpeg the screen says "Needs ffmpeg".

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
