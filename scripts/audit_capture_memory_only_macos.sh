#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macOS Seatbelt audit requires Darwin" >&2
  exit 2
fi
if ! command -v sandbox-exec >/dev/null 2>&1; then
  echo "sandbox-exec is unavailable" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cargo_bin="${CARGO:-$(command -v cargo || true)}"
if [[ -z "$cargo_bin" && -x "$HOME/.cargo/bin/cargo" ]]; then
  cargo_bin="$HOME/.cargo/bin/cargo"
fi
if [[ -z "$cargo_bin" ]]; then
  echo "cargo is unavailable" >&2
  exit 2
fi

profile='(version 1) (allow default) (deny network*) (deny file-write*)'
probe="${TMPDIR:-/tmp}/supernova-sandbox-write-probe-$$"
trap 'rm -f "$probe"' EXIT

/usr/bin/touch "$probe"
if [[ ! -e "$probe" ]]; then
  echo "write control failed: probe directory is not writable" >&2
  exit 1
fi
rm -f "$probe"
if sandbox-exec -p "$profile" /usr/bin/touch "$probe" >/dev/null 2>&1; then
  echo "sandbox negative control failed: file write was allowed" >&2
  exit 1
fi
if [[ -e "$probe" ]]; then
  echo "sandbox negative control failed: probe exists" >&2
  exit 1
fi

socket_probe='import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); s.close()'
if ! /usr/bin/python3 -c "$socket_probe"; then
  echo "network control failed: loopback bind is unavailable" >&2
  exit 1
fi
if sandbox-exec -p "$profile" /usr/bin/python3 -c "$socket_probe" >/dev/null 2>&1; then
  echo "sandbox negative control failed: network bind was allowed" >&2
  exit 1
fi

artifacts="$(
  cd "$repo_root"
  "$cargo_bin" test -p supernova-capture --no-run --message-format=json | /usr/bin/python3 -c '
import json
import sys

names = {"supernova_capture", "memory_only_boundary"}
seen = set()
for line in sys.stdin:
    try:
        message = json.loads(line)
    except json.JSONDecodeError:
        continue
    target = message.get("target", {})
    executable = message.get("executable")
    if (
        message.get("reason") == "compiler-artifact"
        and target.get("name") in names
        and message.get("profile", {}).get("test")
        and executable
        and executable not in seen
    ):
        seen.add(executable)
        print(executable)
'
)"
if [[ -z "$artifacts" ]]; then
  echo "capture test binaries were not produced" >&2
  exit 1
fi

while IFS= read -r binary; do
  echo "Auditing $(basename "$binary") with file writes and network denied"
  sandbox-exec -p "$profile" "$binary" --test-threads=1
done <<< "$artifacts"

echo "PASS: capture tests completed with OS-enforced file-write and network denial"
