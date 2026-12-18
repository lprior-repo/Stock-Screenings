#!/usr/bin/env bash
# Produce a local OCR derivative. The screen's evidence and verdict stay immutable.
set -euo pipefail
umask 077
if [[ $# != 2 ]]; then
    printf '%s\n' 'Usage: review-graphics.sh SCREEN_OUTPUT NEW_OCR_DIRECTORY' >&2
    exit 2
fi
command -v tesseract >/dev/null
command -v sha256sum >/dev/null
shopt -s nullglob
images=("$1"/filings/graphics/*.jpg)
if (( ${#images[@]} == 0 )); then
    printf '%s\n' 'No review JPEGs in this screen' >&2
    exit 1
fi
mkdir -- "$2"
tesseract --version > "$2/engine.txt"
printf 'jpeg_sha256\ttext_sha256\tstatus\n' > "$2/manifest.tsv"
for file in "${images[@]}"; do
    name="${file##*/}"
    expected="${name%.jpg}"
    actual=$(sha256sum < "$file")
    [[ "${actual%% *}" == "$expected" ]] || { printf 'Wrong digest for %s\n' "$file" >&2; exit 1; }
    text="$2/$expected.txt"
    OMP_THREAD_LIMIT=1 timeout 90s tesseract stdin stdout -l eng < "$file" > "$text"
    test -s "$text"
    digest=$(sha256sum < "$text")
    printf '%s\t%s\tunverified_ocr\n' "$expected" "${digest%% *}" >> "$2/manifest.tsv"
done
