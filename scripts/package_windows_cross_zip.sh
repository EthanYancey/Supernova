#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="x86_64-pc-windows-gnu"
package_dir="$repo_root/target/package/windows-cross"
exe="$repo_root/target/$target/release/supernova-shell.exe"
zip_path="$package_dir/Supernova-0.1.0-alpha.2-windows-x86_64-cross.zip"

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
