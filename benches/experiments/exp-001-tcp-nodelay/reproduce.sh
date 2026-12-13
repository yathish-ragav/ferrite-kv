#!/usr/bin/env bash
set -euo pipefail
set -o noclobber
export LC_ALL=C

if [[ $# -ne 2 || ( $1 != baseline && $1 != treatment ) || -z $2 ]]; then
    printf 'Usage: %s {baseline|treatment} OUTPUT.csv\n' "${0##*/}" >&2
    exit 2
fi

if ! command -v redis-benchmark >/dev/null; then
    printf 'redis-benchmark is required on PATH\n' >&2
    exit 1
fi

variant=$1
output=$2
log=$output.log
host=${BENCH_HOST:-127.0.0.1}
port=${BENCH_PORT:-6380}

for path in "$output" "$log"; do
    if [[ -e $path || -L $path ]]; then
        printf 'Refusing to overwrite %s\n' "$path" >&2
        exit 1
    fi
done

exec 3>"$output" 4>"$log"
printf 'variant,pipeline_depth,run,requests_per_second\n' >&3
printf 'variant=%s host=%s port=%s clients=50 requests=100000 command=PING\n' \
    "$variant" "$host" "$port" >&4

capture=$(mktemp)
trap 'rm -f -- "$capture"' EXIT

for pipeline in 1 4 16 32; do
    for run in 1 2 3; do
        printf '\n===== Pipeline depth: %s, run: %s =====\n' "$pipeline" "$run" >&4
        status=0
        redis-benchmark -h "$host" -p "$port" -n 100000 -c 50 -P "$pipeline" -q PING \
            >|"$capture" 2>&1 || status=$?
        cat -- "$capture" >&4
        if (( status != 0 )); then
            printf 'redis-benchmark failed with status %s at depth %s run %s. See %s\n' \
                "$status" "$pipeline" "$run" "$log" >&2
            exit "$status"
        fi

        # Quiet output contains one PING summary. Progress can use carriage returns.
        if ! throughput=$(tr '\r' '\n' <"$capture" | awk '
            BEGIN {
                decimal = "[0-9]+(\\.[0-9]+)?"
                summary = "^[[:blank:]]*PING:[[:blank:]]+" decimal "[[:blank:]]+requests per second"
                suffix = "(,[[:blank:]]*p50=" decimal "[[:blank:]]+msec)?[[:blank:]]*$"
            }
            /^[[:blank:]]*PING:.*requests per second/ {
                count++
                if ($0 ~ (summary suffix) && $2 + 0 > 0)
                    rate = $2
            }
            END {
                if (count != 1 || rate == "") exit 1
                print rate
            }
        '); then
            printf 'Expected one valid PING throughput at depth %s run %s. See %s\n' \
                "$pipeline" "$run" "$log" >&2
            exit 1
        fi
        printf '%s,%s,%s,%s\n' "$variant" "$pipeline" "$run" "$throughput" >&3
    done
done

printf 'Wrote %s and %s\n' "$output" "$log"
