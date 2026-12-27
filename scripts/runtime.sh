#!/usr/bin/env bash
# macOS / Linux. The Host stays up when the lobby exits.
set -euo pipefail

usage() {
    echo "Usage: $0 [directory] [start|stop]" >&2
    exit 2
}

(( $# <= 2 )) || usage
dir="${AIDESK_DATA_DIR:-$HOME/.aidesk/aidesk}"
action=start
case ${1-} in
    start|stop) (( $# == 1 )) || usage; action=$1 ;;
    '') (( $# == 0 )) || usage ;;
    -*) usage ;;
    *) dir=$1; action=${2-start} ;;
esac
[[ $action == start || $action == stop ]] || usage

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
bin="$root/target/debug/aidesk-runtime"
if ! "$bin" host-stop --help &>/dev/null || ( [[ $action == start ]] && ! "$bin" __rc-view --help &>/dev/null ); then
    echo "Build first: cargo build -p aidesk-runtime --features desktop --locked" >&2
    exit 1
fi

case $dir in
    '~') dir="$HOME" ;;
    '~/'*) dir="$HOME/${dir:2}" ;;
esac
case $dir in
    /*) export AIDESK_DATA_DIR="$dir" ;;
    *)  export AIDESK_DATA_DIR="$PWD/$dir" ;;
esac
if [[ $action == stop && ! -e $AIDESK_DATA_DIR ]]; then exit 0; fi
if [[ $action == start ]]; then mkdir -p "$AIDESK_DATA_DIR"; fi
AIDESK_DATA_DIR=$(cd -P "$AIDESK_DATA_DIR" && pwd -P)

if [[ $action == stop ]]; then
    # Only target our exact lobby command, never another data directory or a Viewer.
    expected="$bin --data-dir $AIDESK_DATA_DIR lobby"
    while read -r pid command; do
        [[ $command == "$expected" ]] || continue
        kill -TERM "$pid" || continue
        deadline=$((SECONDS + 20))
        while [[ $(ps -ww -p "$pid" -o command= || true) == "$expected" ]]; do
            if (( SECONDS >= deadline )); then
                echo "Lobby is still running (PID $pid)." >&2
                exit 1
            fi
            sleep 0.2
        done
    done < <(ps -ww -U "$(id -u)" -o pid=,command=)
    exec "$bin" host-stop
fi

export AIDESK_SERVER_URL="${AIDESK_SERVER_URL:-http://47.122.109.66:8080}"

ready() { "$bin" host-status &>/dev/null; }
if ready; then
    echo "Reusing Host: $AIDESK_DATA_DIR"
else
    log=$(mktemp "${TMPDIR:-/tmp}/aidesk-host.XXXXXXXX")
    nohup "$bin" --no-proxy host </dev/null >"$log" 2>&1 &
    pid=$!
    echo "Host PID $pid, log: $log"
    deadline=$((SECONDS + 30))
    until ready; do
        if ! kill -0 "$pid" 2>/dev/null || (( SECONDS >= deadline )); then
            echo "Host did not become ready. Check $log" >&2
            exit 1
        fi
        sleep 0.25
    done
fi
exec "$bin" --data-dir "$AIDESK_DATA_DIR" lobby
