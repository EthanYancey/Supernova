#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="0.1.0-alpha.2"
target="x86_64-pc-windows-gnu"
package_dir="$repo_root/target/package/windows-cross"
exe="$repo_root/target/$target/release/supernova-shell.exe"
zip_path="$package_dir/Supernova-$version-windows-x86_64-cross.zip"

(
  cd "$repo_root"
  cargo build --release -p supernova-shell --target "$target"
)

rm -rf "$package_dir"
mkdir -p "$package_dir"
install -m 755 "$exe" "$package_dir/supernova-shell.exe"
(
  cd "$package_dir"
  rm -f "$(basename "$zip_path")" SHA256SUMS.txt
  zip -q -9 "$(basename "$zip_path")" supernova-shell.exe
  shasum -a 256 "$(basename "$zip_path")" > SHA256SUMS.txt
)

echo "Windows cross ZIP: $zip_path"
cat "$package_dir/SHA256SUMS.txt"

private_key="${SUPERNOVA_RELEASE_PRIVATE_KEY:-}"
if [[ -n "$private_key" ]]; then
  if ! command -v node >/dev/null 2>&1; then
    echo "node is required when SUPERNOVA_RELEASE_PRIVATE_KEY is set" >&2
    exit 2
  fi
  channel="${SUPERNOVA_RELEASE_CHANNEL:-internal}"
  manifest="$package_dir/Supernova-$version-windows-x86_64-cross.zip.manifest.json"
  node "$repo_root/scripts/release_update.mjs" sign --artifact "$zip_path" --private-key "$private_key" --version "$version" --channel "$channel" --target windows-x86_64 --out "$manifest" >/dev/null
  echo "Release manifest: $manifest"
else
  echo "Release signing skipped: set SUPERNOVA_RELEASE_PRIVATE_KEY to sign update manifests"
fi
