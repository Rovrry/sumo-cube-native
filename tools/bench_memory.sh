#!/usr/bin/env bash
set -euo pipefail

# Collect PSS and RSS from /proc/<pid>/smaps_rollup for a running PID or launched binary.

BIN_PATH="./target/release/sumo-cube"
TARGET_PID=""
WAIT_SEC=3
MAX_PSS_MB=70

usage() {
  cat <<'EOF'
Usage: tools/bench_memory.sh [options]
  --pid <PID>          Measure an already running process instead of launching a binary
  --bin <PATH>         Binary to launch (default: ./target/release/sumo-cube)
  --wait <SECONDS>     Seconds to wait after launch before sampling (default: 3)
  --max-pss-mb <MB>    Fail if PSS exceeds this threshold in MiB (default: 70)
  -h, --help           Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --pid)
      TARGET_PID="${2:-}"
      shift 2
      ;;
    --bin)
      BIN_PATH="${2:-}"
      shift 2
      ;;
    --wait)
      WAIT_SEC="${2:-3}"
      shift 2
      ;;
    --max-pss-mb)
      MAX_PSS_MB="${2:-70}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "[bench-memory] Unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

SPAWNED_PID=""
cleanup() {
  if [[ -n "$SPAWNED_PID" ]] && kill -0 "$SPAWNED_PID" 2>/dev/null; then
    kill "$SPAWNED_PID" 2>/dev/null || true
    wait "$SPAWNED_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

if [[ -z "$TARGET_PID" ]]; then
  if [[ ! -x "$BIN_PATH" ]]; then
    echo "[bench-memory] Executable not found: $BIN_PATH" >&2
    echo "[bench-memory] Build first (e.g. cargo build --release -p sumo-app) or pass --pid <PID>." >&2
    exit 1
  fi
  "$BIN_PATH" >/dev/null 2>&1 &
  SPAWNED_PID=$!
  TARGET_PID="$SPAWNED_PID"
  sleep "$WAIT_SEC"
fi

if [[ ! -r "/proc/${TARGET_PID}/smaps_rollup" ]]; then
  echo "[bench-memory] Cannot read /proc/${TARGET_PID}/smaps_rollup (process exited or permission denied)." >&2
  exit 1
fi

extract_kb() {
  local field="$1"
  awk -v key="${field}:" '$1 == key { print $2; found=1; exit } END { if (!found) print 0 }' \
    "/proc/${TARGET_PID}/smaps_rollup"
}

RSS_KB=$(extract_kb "Rss")
PSS_KB=$(extract_kb "Pss")
PSS_ANON_KB=$(extract_kb "Pss_Anon")
PSS_FILE_KB=$(extract_kb "Pss_File")
PSS_SHMEM_KB=$(extract_kb "Pss_Shmem")

PSS_MB=$(awk -v kb="$PSS_KB" 'BEGIN { printf "%.2f", kb / 1024.0 }')
RSS_MB=$(awk -v kb="$RSS_KB" 'BEGIN { printf "%.2f", kb / 1024.0 }')

echo "[bench-memory] PID=${TARGET_PID}"
echo "[bench-memory] RSS=${RSS_MB} MiB (${RSS_KB} KiB)"
echo "[bench-memory] PSS=${PSS_MB} MiB (${PSS_KB} KiB) [anon=${PSS_ANON_KB} KiB, file=${PSS_FILE_KB} KiB, shmem=${PSS_SHMEM_KB} KiB]"

MAX_PSS_KB=$((MAX_PSS_MB * 1024))
if (( PSS_KB > MAX_PSS_KB )); then
  echo "[bench-memory] FAIL — PSS ${PSS_MB} MiB exceeds threshold ${MAX_PSS_MB} MiB" >&2
  exit 1
fi

echo "[bench-memory] PASS — PSS ${PSS_MB} MiB <= ${MAX_PSS_MB} MiB"
