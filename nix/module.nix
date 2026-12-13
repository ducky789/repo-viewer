# NixOS module: one systemd service per published repository (SPEC §16).
self:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:

let
  cfg = config.services.repo-viewer;
  inherit (lib)
    mkOption
    mkEnableOption
    mkPackageOption
    types
    ;

  instanceModule =
    { name, ... }:
    {
      options = {
        repository = mkOption {
          type = types.path;
          example = "/srv/git/proj";
          description = ''
            Repository to serve: a work tree (or a directory inside it) or a bare
            repository. It must be owned by {option}`user`, or git refuses it.
          '';
        };
        user = mkOption {
          type = types.str;
          example = "git";
          description = "User the service runs as; the owner of the repository.";
        };
        group = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Group the service runs as; the user's primary group if null.";
        };
        address = mkOption {
          type = types.str;
          default = "0.0.0.0";
          example = "127.0.0.1";
          description = ''
            IP address to listen on. The default is reachable from the network
            (see {option}`openFirewall`); use `127.0.0.1` behind a reverse proxy.
          '';
        };
        port = mkOption {
          type = types.port;
          default = 3000;
          description = "Port to listen on. Give each instance its own port.";
        };
        openFirewall = mkOption {
          type = types.bool;
          default = false;
          description = "Open {option}`port` in the firewall.";
        };
        baseUrl = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "https://git.example.com";
          description = ''
            External base URL, used for the feeds. If null,
            `http://<LAN address>:<port>` (or `http://<address>:<port>`).
          '';
        };
        name = mkOption {
          type = types.str;
          default = name;
          defaultText = lib.literalExpression "<instance name>";
          description = "Site name shown in the header and the page titles.";
        };
        timezone = mkOption {
          type = types.str;
          default = "Asia/Tokyo";
          description = "IANA time zone for dates.";
        };
      };
    };

  listen =
    inst:
    if lib.hasInfix ":" inst.address then
      "[${inst.address}]:${toString inst.port}"
    else
      "${inst.address}:${toString inst.port}";

  mkService =
    name: inst:
    lib.nameValuePair "repo-viewer-${name}" {
      description = "repo-viewer for ${inst.repository}";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      serviceConfig = {
        Type = "simple";
        User = inst.user;
        Group = lib.mkIf (inst.group != null) inst.group;
        WorkingDirectory = inst.repository;
        ExecStart = utils.escapeSystemdExecArgs (
          [
            (lib.getExe cfg.package)
            "--listen"
            (listen inst)
            "--name"
            inst.name
            "--timezone"
            inst.timezone
            "--cache-dir"
            "/var/cache/repo-viewer/${name}"
          ]
          ++ lib.optionals (inst.baseUrl != null) [
            "--base-url"
            inst.baseUrl
          ]
        );
        CacheDirectory = "repo-viewer/${name}";
        Restart = "on-failure";

        # The web server never writes to the repository.
        ReadOnlyPaths = [ inst.repository ];
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = "read-only";
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
      };
    };
in
{
  options.services.repo-viewer = {
    enable = mkEnableOption "repo-viewer, a read-only web viewer for Git repositories";
    package = mkPackageOption self.packages.${pkgs.stdenv.hostPlatform.system} "repo-viewer" {
      pkgsText = "repo-viewer.packages.\${system}";
    };
    instances = mkOption {
      type = types.attrsOf (types.submodule instanceModule);
      default = { };
      example = lib.literalExpression ''
        {
          proj = {
            repository = "/srv/git/proj";
            user = "git";
            openFirewall = true;
          };
        }
      '';
      description = "Repositories to publish, one service `repo-viewer-<name>` each.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions =
      let
        ports = lib.mapAttrsToList (_: i: i.port) cfg.instances;
      in
      [
        {
          assertion = lib.length ports == lib.length (lib.unique ports);
          message = "services.repo-viewer.instances: every instance needs its own port.";
        }
      ];
    environment.systemPackages = [ cfg.package ];
    systemd.services = lib.mapAttrs' mkService cfg.instances;
    networking.firewall.allowedTCPPorts = lib.concatMap (i: lib.optional i.openFirewall i.port) (
      lib.attrValues cfg.instances
    );
  };
}
