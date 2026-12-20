#!/bin/sh
# Fails on tracked paths that macOS's and Windows' default disks, which
# ignore case, would take for one another, though Linux keeps them apart:
# two paths, or folders, that differ only in case, and two modules an
# import resolves alike there, as `./RowActions` found `rowActions.ts`
# before `RowActions.tsx`.
#
# Usage: scripts/check-case.sh [<file listing paths, a line each>]
set -eu
cd "$(dirname "$0")/.."

list() {
    if [ $# -gt 0 ]; then cat "$1"; else git -c core.quotepath=off ls-files; fi
}

list "$@" | awk '
function seen(kind, name, shown,    lower) {
    lower = tolower(name)
    if (!((kind, lower) in first)) {
        first[kind, lower] = name
        named[kind, lower] = shown
    } else if (first[kind, lower] != name && !((kind, lower, name) in told)) {
        told[kind, lower, name] = 1
        printf "%s and %s differ only in case\n", named[kind, lower], shown
        clashes++
    }
}
{
    path = $0
    seen("path", path, path)
    rest = path
    while (sub(/\/[^\/]*$/, "", rest)) seen("path", rest, rest "/")
    if (match(path, /\.(ts|tsx|js|jsx|mjs)$/)) seen("module", substr(path, 1, RSTART - 1), path)
}
END {
    if (clashes) {
        print "On macOS and Windows these are the same file: rename one." > "/dev/stderr"
        exit 1
    }
}'
