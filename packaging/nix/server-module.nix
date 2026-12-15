self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.silt-server;
in
{
  options.services.silt-server = {
    enable = lib.mkEnableOption "Silt sync server";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.silt;
      defaultText = lib.literalExpression ''
        inputs.silt.packages.''${pkgs.stdenv.hostPlatform.system}.silt
      '';
      description = "The silt package to use.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "silt";
      description = "System user under which the Silt server runs.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "silt";
      description = "System group under which the Silt server runs.";
    };

    dataDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/silt";
      description = "Directory holding server.toml, the SQLite database, blobs, and git mirrors.";
    };

    environmentFile = lib.mkOption {
      type = lib.types.nullOr lib.types.path;
      default = null;
      description = "Optional EnvironmentFile passed to the systemd unit.";
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Extra arguments passed to `silt server run`.";
    };
  };

  config = lib.mkIf cfg.enable {
    users.users = lib.mkIf (cfg.user == "silt") {
      silt = {
        isSystemUser = true;
        group = cfg.group;
        home = cfg.dataDir;
        createHome = true;
      };
    };

    users.groups = lib.mkIf (cfg.group == "silt") {
      silt = { };
    };

    systemd.tmpfiles.rules = [
      "d ${cfg.dataDir} 0750 ${cfg.user} ${cfg.group} -"
    ];

    systemd.services.silt-server = {
      description = "Silt server";
      documentation = [ "https://github.com/Urcra/silt/blob/main/docs/self-hosting.md" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      wantedBy = [ "multi-user.target" ];

      path = [ pkgs.git ];

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        ExecStart = "${lib.getExe cfg.package} server run --data ${lib.escapeShellArg cfg.dataDir} ${lib.escapeShellArgs cfg.extraArgs}";
        Restart = "on-failure";
        RestartSec = 2;
        Environment = [ "SILT_LOG=info" ];
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;
        UMask = "0077";

        # Mirror packaging/systemd/silt-server.service hardening.
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [ cfg.dataDir ];
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        RestrictSUIDSGID = true;
        RestrictRealtime = true;
        RestrictNamespaces = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
        CapabilityBoundingSet = "";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
      };
    };
  };
}
