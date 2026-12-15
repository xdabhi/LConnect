self:
{ config, lib, pkgs, ... }:

let
  cfg = config.services.lconnect;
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
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    services.udev.packages = [ cfg.package ];
    users.groups.lconnect = { };
    users.users.${cfg.user}.extraGroups = [ "lconnect" ];

    services.hardware.openrgb.enable = lib.mkIf cfg.openrgb (lib.mkDefault true);

    environment.sessionVariables.LCONNECT_SOCKET = "/run/lconnect/lconnect.sock";

    systemd.services.lconnect = {
      description = "LConnect - Lian Li fan, LCD and RGB control";
      wantedBy = [ "multi-user.target" ];
      after = [ "systemd-udev-settle.service" ] ++ lib.optional cfg.openrgb "openrgb.service";
      wants = lib.optional cfg.openrgb "openrgb.service";
      environment.LCONNECT_SOCKET = "/run/lconnect/lconnect.sock";
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} daemon";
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
