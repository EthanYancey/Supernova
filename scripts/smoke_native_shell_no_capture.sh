#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "native shell smoke test requires macOS GUI session" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
log_file="$(mktemp "${TMPDIR:-/tmp}/supernova-shell-smoke.XXXXXX")"
shell_pid=''
cleanup() {
  if [[ -n "$shell_pid" ]] && kill -0 "$shell_pid" >/dev/null 2>&1; then
    kill "$shell_pid" >/dev/null 2>&1 || true
    wait "$shell_pid" >/dev/null 2>&1 || true
  fi
  rm -f "$log_file"
}
trap cleanup EXIT

(
  cd "$repo_root"
  cargo build --release -p supernova-shell
)

SUPERNOVA_SHELL_DISABLE_CAPTURE=1 "$repo_root/target/release/supernova-shell" >"$log_file" 2>&1 &
shell_pid=$!
sleep 2

if ! kill -0 "$shell_pid" >/dev/null 2>&1; then
  echo "native shell exited during startup" >&2
  cat "$log_file" >&2
  exit 1
fi
if grep -Eqi 'panicked at|fatal error' "$log_file"; then
  echo "native shell logged a fatal startup error" >&2
  cat "$log_file" >&2
  exit 1
fi
if command -v lsappinfo >/dev/null 2>&1; then
  app_asn="$(lsappinfo find pid="$shell_pid")"
  if [[ -z "$app_asn" ]]; then
    echo "native shell process is alive but was not registered with Launch Services" >&2
    exit 1
  fi
  echo "Launch Services ASN: $app_asn"
fi

kill "$shell_pid"
wait "$shell_pid" >/dev/null 2>&1 || true
shell_pid=''
echo "PASS: native release shell registered with Launch Services and stayed alive for 2s with capture polling disabled"
