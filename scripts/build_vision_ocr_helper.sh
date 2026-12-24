#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
output_dir="${SUPERNOVA_VISION_OCR_OUTPUT_DIR:-$repo_root/target/vision-ocr}"
output="$output_dir/supernova-vision-ocr"
if ! command -v swiftc >/dev/null 2>&1; then
  echo "swiftc is required to build the macOS Vision OCR helper" >&2
  exit 2
fi
mkdir -p "$output_dir"
swiftc -O -parse-as-library -framework CoreGraphics -framework CoreVideo -framework VisionKit -framework Foundation \
  "$repo_root/apps/vision-ocr-helper/main.swift" -o "$output"
chmod 755 "$output"
echo "Built Vision OCR helper: $output"
