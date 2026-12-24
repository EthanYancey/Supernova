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
version="0.1.0-alpha.2"
package_dir="$repo_root/target/package"
app_dir="$package_dir/Supernova.app"
zip_path="$package_dir/Supernova-$version-macos-arm64-adhoc.zip"
dmg_path="$package_dir/Supernova-$version-macos-arm64-adhoc.dmg"

(
  cd "$repo_root"
  cargo build --release -p supernova-shell
  scripts/build_vision_ocr_helper.sh
)

rm -rf "$app_dir"
mkdir -p "$app_dir/Contents/MacOS"
install -m 755 "$repo_root/target/release/supernova-shell" "$app_dir/Contents/MacOS/supernova-shell"
install -m 755 "$repo_root/target/vision-ocr/supernova-vision-ocr" "$app_dir/Contents/MacOS/supernova-vision-ocr"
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

private_key="${SUPERNOVA_RELEASE_PRIVATE_KEY:-}"
if [[ -n "$private_key" ]]; then
  if ! command -v node >/dev/null 2>&1; then
    echo "node is required when SUPERNOVA_RELEASE_PRIVATE_KEY is set" >&2
    exit 2
  fi
  channel="${SUPERNOVA_RELEASE_CHANNEL:-internal}"
  signer="$repo_root/scripts/release_update.mjs"
  zip_manifest="$package_dir/Supernova-$version-macos-arm64-adhoc.zip.manifest.json"
  dmg_manifest="$package_dir/Supernova-$version-macos-arm64-adhoc.dmg.manifest.json"
  node "$signer" sign --artifact "$zip_path" --private-key "$private_key" --version "$version" --channel "$channel" --target macos-arm64 --out "$zip_manifest" >/dev/null
  node "$signer" sign --artifact "$dmg_path" --private-key "$private_key" --version "$version" --channel "$channel" --target macos-arm64 --out "$dmg_manifest" >/dev/null
  echo "Release manifests: $zip_manifest $dmg_manifest"
else
  echo "Release signing skipped: set SUPERNOVA_RELEASE_PRIVATE_KEY to sign update manifests"
fi
