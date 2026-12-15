#!/usr/bin/env bash
# Turns a folder of numbered SVG frames of the live view into one GIF.
#
#   scripts/dev/tui-gif.sh <frames folder> <out.gif> [frames a second, default 8]
#
# Make the frames first, from fastgate/:
#   FASTGATE_PICTURES=<folder> FASTGATE_PICTURE=gif cargo test -p fastgate-tui pictures -- --ignored
# which writes <folder>/violet/ and <folder>/onyx/, one tour each.
#
# Needs:
#   - ImageMagick 7 (`magick`), which joins the frames. It does not draw them, because it drops
#     the box edges and some signs of an SVG.
#   - A headless Chromium, which draws each SVG as a PNG: $CHROME if set, else the newest
#     Playwright headless shell under ~/.cache/ms-playwright, else chromium or google-chrome on
#     PATH.
#
# Frames that equal the one before are merged into it and shown longer, so a still screen costs
# nothing in the GIF.
set -euo pipefail

frames=${1:?usage: tui-gif.sh <frames folder> <out.gif> [frames a second]}
out=${2:?usage: tui-gif.sh <frames folder> <out.gif> [frames a second]}
fps=${3:-8}

command -v magick >/dev/null || { echo "tui-gif: magick (ImageMagick 7) is not on PATH" >&2; exit 3; }

chrome=${CHROME:-}
if [[ -z $chrome ]]; then
  chrome=$(ls -d "$HOME"/.cache/ms-playwright/chromium_headless_shell-*/*/chrome-headless-shell 2>/dev/null | sort -V | tail -1 || true)
fi
if [[ -z $chrome ]]; then
  chrome=$(command -v chromium || command -v chromium-browser || command -v google-chrome || true)
fi
[[ -n $chrome && -x $chrome ]] || { echo "tui-gif: no headless Chromium found; set CHROME" >&2; exit 3; }

shopt -s nullglob
svgs=("$frames"/*.svg)
(( ${#svgs[@]} > 0 )) || { echo "tui-gif: no .svg frames in $frames" >&2; exit 2; }

# The picture's size, from the first frame's own width and height.
read -r width height < <(head -c 400 "${svgs[0]}" |
  sed -nE "s/^<svg[^>]* width='([0-9.]+)' height='([0-9.]+)'.*/\1 \2/p" |
  awk '{ printf "%d %d\n", $1 + 0.999, $2 + 0.999 }')
[[ -n ${width:-} ]] || { echo "tui-gif: cannot read the size of ${svgs[0]}" >&2; exit 2; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Draw every frame, eight at a time. Chromium runs without its sandbox, as Playwright starts it,
# because Ubuntu's AppArmor refuses it the user namespaces the sandbox needs; it opens only these
# local frames and nothing from the network.
export chrome width height work
printf '%s\n' "${svgs[@]}" | xargs -P 8 -I{} bash -c '
  svg=$1
  png="$work/$(basename "${svg%.svg}").png"
  "$chrome" --headless --no-sandbox --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --window-size="$width,$height" --screenshot="$png" "file://$(realpath "$svg")" >/dev/null 2>&1
  # 255 stops xargs at the first frame that fails.
  [[ -s $png ]] || { echo "tui-gif: Chromium drew nothing for $svg" >&2; exit 255; }
' _ {}

# One GIF frame per change, each shown for as many frames as it stayed the same.
args=()
last="" kept="" count=0
step=$((1000 / fps))
flush() {
  [[ -n $kept ]] && args+=(-delay "$((step * count))x1000" "$kept")
  return 0
}
for svg in "${svgs[@]}"; do
  png="$work/$(basename "${svg%.svg}").png"
  sum=$(md5sum <"$png")
  if [[ $sum == "$last" ]]; then
    count=$((count + 1))
    continue
  fi
  flush
  last=$sum kept=$png count=1
done
flush

magick "${args[@]}" -loop 0 -layers Optimize "$out"
echo "tui-gif: $out from ${#svgs[@]} frames, $(( ${#args[@]} / 3 )) after merging, $(du -h "$out" | cut -f1)"
