#!/bin/sh
# Regenerates radio/assets/icon.png and icon.ico from icon.svg. Only needed after editing the SVG.
# Needs rsvg-convert (librsvg2-bin) and ImageMagick.
set -eu
cd "$(dirname "$0")/../radio/assets"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# The radio waves turn to mush below 32 px, so the small sizes leave them out.
echo '#waves { display: none }' > "$tmp/small.css"
for size in 16 24; do
    rsvg-convert -s "$tmp/small.css" -w $size -h $size icon.svg -o "$tmp/$size.png"
done
for size in 32 48 64 128 256; do
    rsvg-convert -w $size -h $size icon.svg -o "$tmp/$size.png"
done
cp "$tmp/256.png" icon.png
convert "$tmp/16.png" "$tmp/24.png" "$tmp/32.png" "$tmp/48.png" "$tmp/64.png" "$tmp/128.png" "$tmp/256.png" icon.ico
