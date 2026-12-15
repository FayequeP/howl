#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ] || [ "$#" -ne 1 ]; then
    echo "Usage on macOS: sh $0 /path/to/freefall" >&2
    exit 2
fi

python="$(cd "$1" && pwd)/.venv/bin/python"
if [ ! -x "$python" ]; then
    echo "Run 'make brain-only' in the Freefall checkout first." >&2
    exit 2
fi

scratch=$(mktemp -d "${TMPDIR:-/tmp}/freefall-demo.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

printf 'run,wall_seconds,peak_rss_bytes\n'
for run in 1 2 3 4 5; do
    if ! env -i HOME="$scratch" PATH=/usr/bin:/bin LC_ALL=C \
        /usr/bin/time -l "$python" -m freefall.cli run --dry-run \
        --provider fake:demo --decider local --capture-backend sck \
        --text 'show me a dry run' >demo.log 2>time.log ||
        ! grep -q 'turn 1: frame #' demo.log ||
        ! grep -q 'result: done after 1 turn(s), 5 command(s): dry run finished, nothing was sent to your apps' demo.log; then
        cat demo.log time.log >&2
        exit 1
    fi
    awk -v run="$run" '
        $2 == "real" { wall = $1 }
        $2 == "maximum" && $3 == "resident" { rss = $1 }
        END {
            if (wall == "" || rss <= 0) exit 1
            printf "%s,%s,%s\n", run, wall, rss
        }
    ' time.log
done
