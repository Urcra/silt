self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.silt-daemon;
  serviceEnv =
    {
      SILT_SUPERVISED = "systemd";
    }
    // lib.optionalAttrs (cfg.dataDir != null) {
      SILT_HOME = toString cfg.dataDir;
    }
    // cfg.environment;
in
{
  options.services.silt-daemon = {
    enable = lib.mkEnableOption "Silt daemon as a lingering systemd user service";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.silt;
      defaultText = lib.literalExpression ''
        inputs.silt.packages.''${pkgs.stdenv.hostPlatform.system}.silt
      '';
      description = "The silt package to install and run.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      description = "Linux user whose lingering systemd user manager runs the Silt daemon.";
    };

    dataDir = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional SILT_HOME override (defaults to ~/.local/share/silt).";
    };

    extraPackages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [ pkgs.git ];
      defaultText = lib.literalExpression "[ pkgs.git ]";
      description = "Extra packages added to the daemon's PATH alongside /run/wrappers/bin, /etc/profiles/per-user/<user>/bin, and /run/current-system/sw/bin.";
    };

    environment = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = "Additional environment variables set for the daemon service.";
    };

    environmentFile = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional EnvironmentFile loaded by the daemon service.";
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Extra arguments passed to `silt daemon run`.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];

    # Keep the user's systemd instance running at boot without an active login session.
    users.users.${cfg.user}.linger = true;

    systemd.user.services.silt-daemon = {
      description = "Silt daemon";
      wantedBy = [ "default.target" ];

      # Never interrupt running agents during `nixos-rebuild switch` (ADR 0222).
      # Upgrades are handed to `silt-daemon-upgrade` below, which asks the running
      # daemon to exit cleanly once idle so systemd restarts it on the new binary.
      restartIfChanged = false;

      # Prepend NixOS setuid wrappers (/run/wrappers/bin for sudo), per-user
      # profiles (e.g. /etc/profiles/per-user/<user>/bin for agent CLIs), and
      # system packages ahead of the default user-unit PATH.
      path = lib.mkBefore (
        [
          "/run/wrappers"
          "/etc/profiles/per-user/${cfg.user}"
          "%h/.local"
          "%h/.nix-profile"
          "/run/current-system/sw"
          cfg.package
        ]
        ++ cfg.extraPackages
      );

      environment = serviceEnv;

      unitConfig = {
        ConditionUser = cfg.user;
      };

      serviceConfig = {
        Type = "simple";
        ExecStart = "/run/current-system/sw/bin/silt daemon run ${lib.escapeShellArgs cfg.extraArgs}";
        Restart = "always";
        RestartSec = 2;
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;
      };
    };

    # Runs after `nixos-rebuild switch` when `cfg.package` changes: arms an
    # immediate supervised exit if no agents are working, or defers until idle.
    systemd.services.silt-daemon-upgrade = {
      description = "Signal Silt daemon to restart when idle after NixOS switch";
      after =
        [ "systemd-user-sessions.service" ]
        ++ lib.optional (config.users.users.${cfg.user}.uid != null)
          "user@${toString config.users.users.${cfg.user}.uid}.service";
      wantedBy = [ "multi-user.target" ];
      restartTriggers = [ cfg.package ];
      environment = serviceEnv;

      serviceConfig = {
        Type = "oneshot";
        User = cfg.user;
        ExecStart = "${lib.getExe cfg.package} daemon restart --if-replaced";
      };
    };
  };
}
