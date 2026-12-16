#!/bin/sh
# A project with the scripted ACP agent, on a machine that can't make Silt's
# sandbox, and the web UI started: Deep research runs there on the person's
# files alone, with nothing to sign in to. Prints the details as one JSON line.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
silt="${SILT:-$root/target/debug/silt}"
fake="${SILT_FAKE_AGENT:-$(dirname "$silt")/silt-fake-agent}"
[ -x "$fake" ] || fake="$root/target/debug/silt-fake-agent"
work=$(mktemp -d /tmp/silt-research-XXXXXX)
trap 'status=$?; [ "$status" -eq 0 ] || "$root/web/e2e/abandon.sh" "$work" "$silt"; exit "$status"' EXIT
export SILT_HOME="$work/silt"
export SILT_VOICE_BIN="${SILT_VOICE_BIN:-/nonexistent}"
export CLAUDE_CONFIG_DIR="$work/claude"
export HOME="$work/home"
unset CODEX_HOME GEMINI_CLI_HOME COPILOT_HOME XDG_DATA_HOME XDG_CONFIG_HOME
# No sandbox on any machine the tests run on, so they do the same everywhere.
export SILT_BWRAP="$work/no-bwrap"
mkdir -p "$HOME" "$CLAUDE_CONFIG_DIR" "$SILT_HOME" "$work/repo/src"
printf '[{"id": "fake", "name": "Fake agent", "command": "%s"}]\n' "$fake" > "$SILT_HOME/agents.json"
cd "$work/repo"
git init -q -b main
printf 'fn main() {}\n' > src/main.rs
git add .
git -c user.name=t -c user.email=t@example.com commit -q -m init
url=$("$silt" open --no-browser)
printf '{"url":"%s","siltHome":"%s","work":"%s"}\n' "$url" "$SILT_HOME" "$work"
