#!/usr/bin/env bash
set -euo pipefail
experiment=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/ferrite-kv-task016-target}"

case "${1:-validate}" in
    validate)
        [[ $# -le 1 ]] || exit 2
        for mode in pilot primary; do
            python3 -B "$experiment/run.py" validate --config "$experiment/config/$mode.json"
        done
        ;;
    export)
        [[ $# -eq 2 && -d $2 ]] || exit 2
        for mode in pilot primary; do
            python3 -B "$experiment/run.py" export --config "$experiment/config/$mode.json" \
                --output "$2/$mode.schedule.json"
        done
        ;;
    smoke)
        [[ $# -eq 2 ]] || exit 2
        exec python3 -B "$experiment/run.py" smoke --output-root "$2" \
            --server "$CARGO_TARGET_DIR/release/ferrite-kv" \
            --driver "$CARGO_TARGET_DIR/release/examples/exp002"
        ;;
    verify|resume)
        [[ $# -eq 2 ]] || exit 2
        exec python3 -B "$experiment/run.py" "$1" --campaign "$2"
        ;;
    *)
        printf 'Usage: %s [validate | export DIRECTORY | smoke DIRECTORY | verify CAMPAIGN | resume CAMPAIGN]\n' "${0##*/}" >&2
        exit 2
        ;;
esac
