#!/usr/bin/env bash
set -euo pipefail

# Reusable headless GUI smoke runner: starts Xvfb, launches the command under
# software OpenGL (Glow), prints its log, and requires exit code 124 (still
# alive when the timeout expired).
#
# Usage: smoke-gui.sh [--seconds N] [--user USER] [--display :99] -- <cmd...>

SECS=15
RUN_AS_USER=""
DISP=":99"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --seconds) SECS="$2"; shift 2 ;;
    --user) RUN_AS_USER="$2"; shift 2 ;;
    --display) DISP="$2"; shift 2 ;;
    --) shift; break ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ $# -eq 0 ]]; then
  echo "Usage: smoke-gui.sh [--seconds N] [--user USER] [--display :99] -- <cmd...>" >&2
  exit 2
fi

DISP_NUM="${DISP#:}"
SOCKET="/tmp/.X11-unix/X${DISP_NUM}"
LOG_DIR="${RUNNER_TEMP:-/tmp}"
mkdir -p "$LOG_DIR"
XVFB_LOG="$(mktemp "${LOG_DIR}/smoke-xvfb.XXXXXX.log")"
APP_LOG="$(mktemp "${LOG_DIR}/smoke-app.XXXXXX.log")"

xvfb_pid=""
cleanup() {
  if [[ -n "$xvfb_pid" ]]; then
    kill "$xvfb_pid" 2>/dev/null || true
    wait "$xvfb_pid" 2>/dev/null || true
  fi
  rm -f "$XVFB_LOG" "$APP_LOG"
}
trap cleanup EXIT

Xvfb "$DISP" -screen 0 1280x800x24 -ac -nolisten tcp >"$XVFB_LOG" 2>&1 &
xvfb_pid=$!

for _ in {1..40}; do
  [[ -S "$SOCKET" ]] && break
  sleep 0.25
done
if [[ ! -S "$SOCKET" ]]; then
  echo "Xvfb socket $SOCKET did not appear." >&2
  cat "$XVFB_LOG" >&2 || true
  exit 1
fi

set +e
if [[ -n "$RUN_AS_USER" ]]; then
  timeout --signal=TERM --kill-after=5s "${SECS}s" \
    runuser -u "$RUN_AS_USER" -- env \
      DISPLAY="$DISP" \
      HOME="/home/${RUN_AS_USER}" \
      LIBGL_ALWAYS_SOFTWARE=1 \
      WORDHUNTER_NATIVE_RENDERER=glow \
      "$@" >"$APP_LOG" 2>&1
else
  timeout --signal=TERM --kill-after=5s "${SECS}s" \
    env \
      DISPLAY="$DISP" \
      LIBGL_ALWAYS_SOFTWARE=1 \
      WORDHUNTER_NATIVE_RENDERER=glow \
      "$@" >"$APP_LOG" 2>&1
fi
status=$?
set -e

cat "$APP_LOG" || true
if [[ "$status" -ne 124 ]]; then
  echo "GUI smoke test exited with status ${status} instead of staying alive for ${SECS}s (124)." >&2
  exit 1
fi
