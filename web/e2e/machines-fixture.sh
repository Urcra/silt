#!/bin/sh
# Two machines as the desktop app shows them (ADR 0136): A, a laptop with a
# few threads of its own, and B, a desktop holding the store shaped like real
# use (ADR 0175), each with its daemon and its web UI started. Prints the
# details as one JSON line: each machine's URL and data dir, and what
# silt-bench says B holds.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
silt="${SILT:-$root/target/perf/silt}"
bench="${SILT_BENCH:-$(dirname "$silt")/silt-bench}"
work=$(mktemp -d /tmp/silt-machines-XXXXXX)
trap 'status=$?; [ "$status" -eq 0 ] || "$root/web/e2e/abandon.sh" "$work" "$silt"; exit "$status"' EXIT
unset CODEX_HOME GEMINI_CLI_HOME COPILOT_HOME XDG_DATA_HOME XDG_CONFIG_HOME
export SILT_VOICE_BIN="${SILT_VOICE_BIN:-/nonexistent}"

# Points this shell at machine `$1`.
machine() {
    export SILT_HOME="$work/$1/silt"
    export CLAUDE_CONFIG_DIR="$work/$1/claude"
    export HOME="$work/$1/home"
    mkdir -p "$HOME" "$CLAUDE_CONFIG_DIR"
}

machine b
set --
[ -n "${SILT_BENCH_FIXTURES:-}" ] && set -- --fixtures "$SILT_BENCH_FIXTURES"
held=$("$bench" "$@" --silt "$silt" real-store "$SILT_HOME" | tail -n 1)
urlB=$("$silt" open --no-browser)

machine a
for name in one two; do
    repo="$work/a/$name"
    mkdir -p "$repo/src"
    printf 'fn main() {}\n' > "$repo/src/main.rs"
    git -C "$repo" init -q -b main
    git -C "$repo" add .
    git -C "$repo" -c user.name=t -c user.email=t@example.com commit -q -m init
    session=$(python3 -c 'import uuid; print(uuid.uuid4())')
    project="$CLAUDE_CONFIG_DIR/projects/$(printf '%s' "$repo" | sed 's/[^a-zA-Z0-9]/-/g')"
    mkdir -p "$project"
    node "$root/web/e2e/real-transcript.mjs" "$repo" "$session" 20 > "$project/$session.jsonl"
    (cd "$repo" && "$silt" track > /dev/null)
done
urlA=$("$silt" open --no-browser)

printf '{"work":"%s","a":{"url":"%s","siltHome":"%s"},"b":{"url":"%s","siltHome":"%s"},"held":%s}\n' \
    "$work" "$urlA" "$work/a/silt" "$urlB" "$work/b/silt" "$held"
