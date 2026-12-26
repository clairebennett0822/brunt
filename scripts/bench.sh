#!/usr/bin/env bash
# Compares brunt with oha and wrk against a local server.
#
# Usage: scripts/bench.sh [seconds per run] [connections]
#
# Tools that are not installed are skipped. The server runs on the same
# machine, so throughput is only comparable between tools, not in absolute
# terms. Close other programs and compare several runs.
set -euo pipefail
cd "$(dirname "$0")/.."

seconds=${1:-8}
connections=${2:-50}
address=127.0.0.1:18080
url=http://$address/

cargo build --release --quiet -p brunt-engine --examples
bin=${CARGO_TARGET_DIR:-target}/release/examples

server=
stop_server() {
    if [[ -n $server ]]; then
        kill "$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop_server EXIT

start_server() {
    stop_server
    "$bin/target" "$address" "$@" &
    server=$!
    for _ in {1..50}; do
        if curl --silent --output /dev/null --max-time 2 "$url"; then
            return
        fi
        sleep 0.1
    done
    echo "the server did not start on $address" >&2
    exit 1
}

row() { printf '%-18s %12s %10s %10s %10s\n' "$@"; }

# Each of these prints: requests/s, p50, p90, p99 (in milliseconds).
run_brunt() {
    "$bin/load" "$url" "$seconds" "$@" | awk '
        $1 == "requests/s" { rps = $2 }
        $1 == "p50" { p50 = $2 }
        $1 == "p90" { p90 = $2 }
        $1 == "p99" { p99 = $2 }
        END { print rps, p50, p90, p99 }'
}

run_oha() {
    oha --no-tui --output-format json -z "${seconds}s" "$@" "$url" | python3 -c '
import json, sys
report = json.load(sys.stdin)
latency = report["latencyPercentiles"]
rps = report["summary"]["requestsPerSec"]
print(f"{rps:.0f}", *(f"{latency[p] * 1000:.3f}" for p in ("p50", "p90", "p99")))'
}

run_wrk() {
    wrk --latency -t4 -c"$connections" -d"${seconds}s" "$url" | awk '
        function millis(text) {
            if (text ~ /us$/) return text / 1000
            if (text ~ /ms$/) return text + 0
            return text * 1000
        }
        $1 == "50%" { p50 = millis($2) }
        $1 == "90%" { p90 = millis($2) }
        $1 == "99%" { p99 = millis($2) }
        $1 == "Requests/sec:" { rps = $2 }
        END { printf "%.0f %.3f %.3f %.3f\n", rps, p50, p90, p99 }'
}

has() { command -v "$1" >/dev/null || { echo "$1 is not installed, skipped"; return 1; }; }

# Values are split into columns on purpose.
# shellcheck disable=SC2046
{
    echo "Throughput: $connections connections, the server answers at once"
    row tool requests/s "p50 ms" "p90 ms" "p99 ms"
    start_server
    row brunt $(run_brunt "$connections")
    if has oha; then row oha $(run_oha -c "$connections"); fi
    if has wrk; then row wrk $(run_wrk); fi

    # A single connection has to wait while the server stalls. With the
    # correction, both tools should report the same high percentiles.
    echo
    echo "Fixed rate: 20 requests/s on 1 connection, 20 ms, every 50th request 1 s"
    row tool requests/s "p50 ms" "p90 ms" "p99 ms"
    start_server stall
    row brunt $(run_brunt 1 20)
    if has oha; then
        start_server stall
        row oha $(run_oha -c 1 -q 20 --latency-correction)
        start_server stall
        row "oha uncorrected" $(run_oha -c 1 -q 20)
    fi
}
