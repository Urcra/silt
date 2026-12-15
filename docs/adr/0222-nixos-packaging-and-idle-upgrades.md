# 0222: NixOS flake, modules, and idle-aware service upgrades

- Status: accepted
- Date: 2026-12-15
- Builds on: [ADR 0013](0013-accounts-orgs-and-self-hosting.md), [ADR 0100](0100-update-channels.md), [ADR 0108](0108-machines-over-ssh.md), [ADR 0109](0109-installing-and-updating-silt-over-ssh.md)

## Context

Running Silt on a declarative NixOS server today requires copying a binary built elsewhere and enabling `programs.nix-ld`, keeping versions aligned by hand, and writing ad-hoc systemd units.

NixOS also creates an upgrade hazard: `nixos-rebuild switch` restarts systemd units whose `ExecStart` store path changed, which would kill running unattended agents mid-turn. Silt already has `Request::RestartWhenIdle` / `silt daemon restart` (ADR 0100), but it assumes an unmanaged daemon and spawns `<exe> daemon restart --now` detached—escaping systemd's cgroup, unit environment, and supervision.

## Decision

**Ship a Nix flake with package and NixOS modules, plus supervised idle-restart support in `silt-daemon`.**

1. **Flake outputs (`flake.nix`):**
   - `packages.<system>.silt` (`x86_64-linux`, `aarch64-linux`, `aarch64-darwin`): builds `silt` reproducibly with `SILT_BUILD_CHANNEL=stable` and `SILT_BUILD_COMMIT` from the flake revision, accepting optional `prebuiltWeb` / `prebuiltPlugins` (`SILT_PREBUILT_PLUGINS_DIR` in `silt-shipped/build.rs`) so sandboxed Nix builds work cleanly offline.
   - `nixosModules.silt-daemon`, `nixosModules.silt-server`, `nixosModules.default`, and `overlays.default`.

2. **Supervised idle restart (`silt-daemon`, `silt-cli`):**
   - When `silt daemon run` runs under systemd (`SILT_SUPERVISED=systemd` or `NOTIFY_SOCKET`), `Request::RestartWhenIdle` / `silt daemon restart` does not spawn a detached daemon.
   - If no agents are working, the daemon flushes state, preserves the web UI port (`keep_web`), and exits cleanly so systemd starts the upgraded binary inside the unit.
   - If agents are working, it arms `restart_when_idle` and exits cleanly once the last working agent finishes its turn.
   - `silt daemon restart --if-replaced` returns `0` immediately after arming a supervised idle restart.

3. **NixOS modules (`packaging/nix/`):**
   - **`services.silt-server`:** system service mirroring `packaging/systemd/silt-server.service` hardening, with options for `package`, `user`, `group`, `dataDir`, `environmentFile`, and `extraArgs` (runtime `listen` / `public_url` stay in `server.toml` under `dataDir`).
   - **`services.silt-daemon`:** lingering systemd user service for a configured `user` (`users.users.<user>.linger = true`), with `Restart = "always"`, `Environment = [ "SILT_SUPERVISED=systemd" ]`, `restartIfChanged = false`, configurable `dataDir` / `extraPackages` / `environmentFile`, and an activation hook running `silt daemon restart --if-replaced` so upgrades happen immediately when idle or as soon as active turns finish.

4. **Headless SSH sign-in documentation (`docs/guide/nixos.md`, `docs/self-hosting.md`):**
   - Document configuring `services.silt-server` and `services.silt-daemon`, pinning Silt in `flake.lock`, and signing a headless daemon in over SSH.

## Consequences

- NixOS hosts run and upgrade Silt declaratively without `programs.nix-ld` or hand-copied binaries.
- `nixos-rebuild switch` never interrupts an active agent turn; systemd cleanly starts the new store path once agents are idle.
- `SILT_SUPERVISED=systemd` also benefits non-NixOS Linux hosts running `packaging/systemd/silt-daemon.service`.
- `silt-desktop` and `silt-voice` remain outside the initial flake package.
