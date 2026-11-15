#!/bin/bash
# Render the Local Image AI icon: the Local Image icon with ai-badge.svg on top, at the hicolor
# sizes Local Image ships. Needs ImageMagick 7 with SVG support. Run after either source changes.
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
base="$here/../../assets/app-icon/local-image-1024.png"
for size in 16 24 32 48 64 128 256 512; do
  out="$here/icons/hicolor/${size}x${size}/apps/io.github.zdbosoxfan.LocalImageAI.png"
  mkdir -p "$(dirname -- "$out")"
  magick "$base" -background none "$here/ai-badge.svg" -composite -filter Lanczos -resize "${size}x${size}" -strip "PNG32:$out"
done
