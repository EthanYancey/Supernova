#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macOS packaging requires Darwin" >&2
  exit 2
fi
if [[ "$(uname -m)" != "arm64" ]]; then
  echo "macOS packaging currently targets Apple Silicon arm64" >&2
  exit 2
fi
for tool in cargo codesign plutil ditto hdiutil shasum; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "required tool is unavailable: $tool" >&2
    exit 2
  fi
done

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
package_dir="$repo_root/target/package"
app_dir="$package_dir/Supernova.app"
zip_path="$package_dir/Supernova-0.1.0-alpha.2-macos-arm64-adhoc.zip"
dmg_path="$package_dir/Supernova-0.1.0-alpha.2-macos-arm64-adhoc.dmg"

(
  cd "$repo_root"
  cargo build --release -p supernova-shell
)

rm -rf "$app_dir"
mkdir -p "$app_dir/Contents/MacOS"
install -m 755 "$repo_root/target/release/supernova-shell" "$app_dir/Contents/MacOS/supernova-shell"
install -m 644 "$repo_root/packaging/macos/Info.plist" "$app_dir/Contents/Info.plist"
plutil -lint "$app_dir/Contents/Info.plist"

codesign --force --deep --options runtime --timestamp=none --sign - "$app_dir"
codesign --verify --deep --strict --verbose=2 "$app_dir"
signature_info="$(codesign -dv --verbose=4 "$app_dir" 2>&1)"
if ! grep -Fq "Signature=adhoc" <<< "$signature_info"; then
  echo "expected an ad-hoc signature" >&2
  exit 1
fi

rm -f "$zip_path" "$dmg_path" "$package_dir/SHA256SUMS.txt"
ditto -c -k --sequesterRsrc --keepParent "$app_dir" "$zip_path"
hdiutil create -volname "Supernova" -srcfolder "$app_dir" -ov -format UDZO "$dmg_path"
(
  cd "$package_dir"
  shasum -a 256 "$(basename "$zip_path")" "$(basename "$dmg_path")" > SHA256SUMS.txt
)

echo "Packaged ad-hoc app: $app_dir"
echo "ZIP: $zip_path"
echo "DMG: $dmg_path"
cat "$package_dir/SHA256SUMS.txt"
