self:
{ config, lib, pkgs, ... }:

let
  cfg = config.services.lconnect;

  # Turns off the listed OpenRGB detectors in OpenRGB's own settings file, so
  # OpenRGB never opens hardware LConnect drives itself.
  disableDetectors = pkgs.writeShellScript "openrgb-disable-detectors" ''
    set -eu
    f=/var/lib/OpenRGB/OpenRGB.json
    [ -s "$f" ] || echo '{}' > "$f"
    ${lib.getExe pkgs.jq} --argjson off ${
      lib.escapeShellArg (builtins.toJSON (lib.genAttrs cfg.openrgbDisabledDetectors (_: false)))
    } '.Detectors.detectors = ((.Detectors.detectors // {}) + $off)' "$f" > "$f.lconnect-tmp"
    mv "$f.lconnect-tmp" "$f"
  '';
in
{
  options.services.lconnect = {
    enable = lib.mkEnableOption "LConnect, the Lian Li fan / LCD / RGB daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "lconnect.packages.\${system}.default";
      description = "The LConnect package.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      example = "alice";
      description = ''
        User the daemon runs as. It reads its config from that user's
        ~/.config/lconnect/config.json, which the GUI edits, and starts at boot
        so fans are controlled before anyone logs in.
      '';
    };

    openrgb = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Also enable the OpenRGB SDK server (services.hardware.openrgb) for non Lian Li RGB devices.";
    };

    openrgbDevices = lib.mkOption {
      type = lib.types.nullOr (lib.types.listOf lib.types.str);
      default = null;
      example = [ "type:ram" "openrgb:Corsair K70" ];
      description = ''
        OpenRGB devices LConnect may drive. Each entry is a device type
        (`type:ram`, `type:keyboard`, `type:gpu`...), a device id
        (`openrgb:<name>`) or an exact OpenRGB device name. Devices not listed
        are left alone. `null` means none, unless picked in the GUI; a list
        saved from the GUI's Settings page takes precedence over this one.
      '';
    };

    memorySensors = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Read the memory's temperature and speed for the Thermalright MC-3
        Digital display and the LCD dashboard: loads the spd5118 (DDR5) and
        jc42 (DDR4) temperature drivers, and has the service read the memory
        speed from the SMBIOS tables as root before it starts (the daemon
        itself runs as `user` and can't read them).
      '';
    };

    openrgbNzxtN7B850 = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Build OpenRGB with the NZXT N7 B850 motherboard's RGB controller
        (USB 1e71:2026) added to its NZXT Hue 2 driver (the one OpenRGB uses
        for the N7 B650E, 1e71:201b), and lets that driver take an LED count for
        plain ARGB strips it cannot detect. OpenRGB 1.1 doesn't list this board, so
        its ARGB/RGB headers don't show up otherwise. OpenRGB is then built
        from source. Only applied to OpenRGB 1.1.
      '';
    };

    openrgbDisabledDetectors = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ "Lian Li Universal Screen" ];
      description = ''
        OpenRGB detectors to switch off whenever services.hardware.openrgb is
        enabled, so OpenRGB doesn't open devices LConnect drives itself.
        "Lian Li Universal Screen" is OpenRGB's driver for the 8.8" screen's
        ARGB frame. This pins OpenRGB's settings to /var/lib/OpenRGB.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    services.udev.packages = [ cfg.package ];
    users.groups.lconnect = { };
    boot.kernelModules = lib.mkIf cfg.memorySensors [ "spd5118" "jc42" ];
    users.users.${cfg.user}.extraGroups = [ "lconnect" ];

    services.hardware.openrgb.enable = lib.mkIf cfg.openrgb (lib.mkDefault true);
    services.hardware.openrgb.package = lib.mkIf (cfg.openrgbNzxtN7B850 && lib.versions.majorMinor pkgs.openrgb.version == "1.1") (
      pkgs.openrgb.overrideAttrs (old: {
        patches = (old.patches or [ ]) ++ [ ./patches/openrgb-nzxt-n7-b850.patch ];
      })
    );
    warnings = lib.optional (cfg.openrgbNzxtN7B850 && lib.versions.majorMinor pkgs.openrgb.version != "1.1")
      "services.lconnect.openrgbNzxtN7B850: the patch is for OpenRGB 1.1, but nixpkgs has ${pkgs.openrgb.version}; OpenRGB was left unpatched.";

    systemd.services.openrgb = lib.mkIf (config.services.hardware.openrgb.enable && cfg.openrgbDisabledDetectors != [ ]) {
      environment.XDG_CONFIG_HOME = "/var/lib"; # settings in /var/lib/OpenRGB/OpenRGB.json
      serviceConfig.ExecStartPre = [ "-${disableDetectors}" ];
    };

    environment.sessionVariables.LCONNECT_SOCKET = "/run/lconnect/lconnect.sock";

    systemd.services.lconnect = {
      description = "LConnect - Lian Li fan, LCD and RGB control";
      wantedBy = [ "multi-user.target" ];
      after = [ "systemd-udev-settle.service" ] ++ lib.optional cfg.openrgb "openrgb.service";
      wants = lib.optional cfg.openrgb "openrgb.service";
      # GPU temperature on NVIDIA comes from nvidia-smi, which isn't on a
      # system service's PATH by default.
      path = lib.optional (lib.elem "nvidia" config.services.xserver.videoDrivers) config.hardware.nvidia.package.bin;
      environment = {
        LCONNECT_SOCKET = "/run/lconnect/lconnect.sock";
      } // lib.optionalAttrs (cfg.openrgbDevices != null) {
        LCONNECT_OPENRGB_DEVICES = builtins.toJSON cfg.openrgbDevices;
      };
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} daemon";
        # "+": as root, to read the SMBIOS memory tables; "-": not fatal.
        ExecStartPre = lib.mkIf cfg.memorySensors [
          "-+${lib.getExe cfg.package} memory-info --write /run/lconnect/memory.json"
        ];
        User = cfg.user;
        Group = "lconnect";
        SupplementaryGroups = [ "lconnect" ];
        RuntimeDirectory = "lconnect";
        RuntimeDirectoryMode = "0750";
        Restart = "on-failure";
        RestartSec = 3;
      };
    };
  };
}
