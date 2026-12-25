#!/bin/sh
# Makes the PNG files in docs/screenshots (or the folder given) smaller without changing a pixel.
# Run it after rendering screenshots, before the commit. Needs ffmpeg.
set -eu
folder=${1:-$(dirname "$0")/screenshots}
small=$(mktemp --suffix=.png)
trap 'rm -f "$small"' EXIT

pixels() {
    ffmpeg -v error -nostdin -i "$1" -pix_fmt rgba -f md5 -
}

for file in "$folder"/*.png; do
    ffmpeg -v error -nostdin -y -i "$file" -compression_level 9 -pred mixed -frames:v 1 "$small"
    if [ "$(pixels "$file")" != "$(pixels "$small")" ]; then
        echo "$file: left alone, the pixels would change" >&2
    elif [ "$(wc -c <"$small")" -lt "$(wc -c <"$file")" ]; then
        cat "$small" >"$file"
    fi
done
