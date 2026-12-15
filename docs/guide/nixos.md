# Running Silt on NixOS

Silt ships a Nix flake at the repository root with a `silt` package and NixOS modules for both `silt-server` and `silt-daemon` ([ADR 0222](../adr/0222-nixos-packaging-and-idle-upgrades.md)).

## 1. Add Silt to your flake

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    silt.url = "github:Urcra/silt";
  };

  outputs = { self, nixpkgs, silt, ... }: {
    nixosConfigurations.nuc = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        silt.nixosModules.default
        ./configuration.nix
      ];
    };
  };
}
```

Pin Silt's version in `flake.lock` so your laptop and server stay on the same protocol version. Both NixOS modules default to `silt.packages.${system}.silt` built against Silt's own pinned `nixpkgs` (with the embedded web UI and shipped WASI plugins enabled by default), so no overlay is required.

## 2. Enable the server and daemon

In `configuration.nix`:

```nix
{ pkgs, ... }:
{
  services.silt-server = {
    enable = true;
    dataDir = "/var/lib/silt";
  };

  services.silt-daemon = {
    enable = true;
    user = "agent";
    extraPackages = with pkgs; [ git nodejs bubblewrap ];
  };
}
```

- `services.silt-server` runs as a hardened system service (`silt-server.service`), matching `packaging/systemd/silt-server.service`. Initialize `/var/lib/silt` once with `silt server init --data /var/lib/silt --listen 127.0.0.1:7450 --public-url https://silt.tailnet.ts.net --take-threads`.
- `services.silt-daemon` enables `users.users.agent.linger = true` and runs `silt daemon run` as a lingering systemd user service with `SILT_SUPERVISED=systemd`. Its `PATH` automatically prepends `/run/wrappers/bin` (so `sudo` works), `/etc/profiles/per-user/<user>/bin` (for per-user packages such as Claude Code), `~/.local/bin`, `~/.nix-profile/bin`, and `/run/current-system/sw/bin` ahead of `extraPackages`.

## 3. Upgrades without interrupting agents

`services.silt-daemon` sets `restartIfChanged = false` so `nixos-rebuild switch` never kills a running agent mid-turn. Instead, a companion oneshot (`silt-daemon-upgrade.service`) runs `silt daemon restart --if-replaced` after switching:

- When no agent is working, the daemon flushes state and exits cleanly, and systemd immediately starts the newly activated binary.
- When an agent is mid-turn, `nixos-rebuild switch` returns immediately and the daemon hands over to the new binary as soon as active turns finish.

## 4. Sign a headless daemon in over SSH

On a headless server without a local browser, sign the daemon's Linux user into your server over SSH using `--user` (password prompt) or a device approval link opened on your laptop:

```sh
ssh nuc
sudo -u agent -H silt auth login --server https://silt.tailnet.ts.net --user alice
```

To verify the connection and daemon status:

```sh
sudo -u agent -H silt daemon status
sudo -u agent -H silt auth status
```

## 5. Starting unattended threads from scripts

Once signed in, systemd timers or alert hooks running as `agent` can start, prompt, watch, and settle threads directly without touching internal web endpoints ([ADR 0220](../adr/0220-headless-thread-control.md), [ADR 0221](../adr/0221-thread-labels.md)):

```sh
# Check whether an open triage thread already exists for this problem key
open=$(silt log --label origin=nuc-triage --label key=qbittorrent --unsettled --json)

# Start a new triage thread
id=$(silt thread new --clone /srv/nuc-nix --agent claude --setting model=opus \
  --preset full --isolated --title "Fix qbittorrent" \
  --label origin=nuc-triage --label key=qbittorrent \
  --prompt-file - --print-id <<'EOF'
qbittorrent.service failed healthcheck at 14:02. Diagnose, fix, and call silt_settle when done.
EOF
)

# Wait for the agent to become active or fall back on non-zero exit
silt thread status "$id" --wait-until active --timeout 2m --json
```
