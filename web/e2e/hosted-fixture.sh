#!/bin/sh
# A server holding the store shaped like real use (ADR 0175), pushed to it
# by a machine signed in as alice, for the hosted app (`/app/`) to be
# measured on. The machine's daemon isn't left running: the hosted app reads
# the server only. Prints the details as one JSON line: the server's URL, the
# password, and what silt-bench says the store holds.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
silt="${SILT:-$root/target/perf/silt}"
bench="${SILT_BENCH:-$(dirname "$silt")/silt-bench}"
work=$(mktemp -d /tmp/silt-hosted-XXXXXX)
trap 'status=$?; [ "$status" -eq 0 ] || "$root/web/e2e/abandon.sh" "$work" "$silt"; exit "$status"' EXIT
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
url="http://127.0.0.1:$port"
password="correct horse battery"

printf '%s\n' "$password" | "$silt" server init --data "$work/server" --listen "127.0.0.1:$port" --public-url "$url" --password-stdin --take-threads > /dev/null
printf '%s\n' "$password" | "$silt" server user add alice --password-stdin --data "$work/server" > /dev/null
"$silt" server run --data "$work/server" > "$work/server.log" 2>&1 &
echo $! > "$work/server.pid"
for _ in $(seq 1 50); do
    python3 -c "import socket; socket.create_connection(('127.0.0.1', $port), 1)" 2>/dev/null && break
    sleep 0.1
done

export SILT_HOME="$work/a/silt"
export CLAUDE_CONFIG_DIR="$work/a/claude"
export HOME="$work/a/home"
unset CODEX_HOME GEMINI_CLI_HOME COPILOT_HOME XDG_DATA_HOME XDG_CONFIG_HOME
mkdir -p "$HOME" "$CLAUDE_CONFIG_DIR"
set --
[ -n "${SILT_BENCH_FIXTURES:-}" ] && set -- --fixtures "$SILT_BENCH_FIXTURES"
held=$("$bench" "$@" --silt "$silt" real-store "$SILT_HOME" | tail -n 1)
cd "$work"
printf '%s\n' "$password" | "$silt" auth login --server "$url" --user alice --name a > /dev/null
"$silt" sync --once > /dev/null

printf '{"url":"%s","password":"%s","work":"%s","siltHome":"%s","pidFile":"%s","held":%s}\n' \
    "$url" "$password" "$work" "$SILT_HOME" "$work/server.pid" "$held"
