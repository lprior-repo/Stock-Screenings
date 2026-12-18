#!/usr/bin/env bash
# Render each page before OCR so missing PDF text mappings cannot scramble text.
set -euo pipefail
umask 077
if [[ $# != 3 ]]; then
    printf '%s\n' 'Usage: review-pdf.sh ARCHIVE_OBJECTS PDF_SHA256 NEW_DIRECTORY' >&2
    exit 2
fi
for tool in pdfinfo pdftoppm tesseract sha256sum timeout; do
    command -v "$tool" >/dev/null
done
mkdir -- "$3"
pdf="$3/source.pdf"
"${US_ARCHIVE:-target/release/us-archive}" read "$1" "$2" "$pdf"
pages=$(LC_ALL=C pdfinfo "$pdf" | awk '$1=="Pages:" {print $2}')
[[ "$pages" =~ ^[1-9][0-9]{0,3}$ ]] && ((pages<=250)) || { echo 'Page count out of bounds' >&2; exit 1; }
tesseract --version > "$3/engine.txt"
printf 'source_sha256\tpage\timage_sha256\ttext_sha256\tstatus\n' > "$3/manifest.tsv"
for ((page=1;page<=pages;page++));do
    stem=$(printf '%s/page-%03d' "$3" "$page")
    timeout 60s pdftoppm -f "$page" -l "$page" -singlefile -scale-to 1800 -png "$pdf" "$stem"
    OMP_THREAD_LIMIT=1 timeout 90s tesseract stdin stdout -l eng < "$stem.png" > "$stem.txt"
    image=$(sha256sum < "$stem.png")
    text=$(sha256sum < "$stem.txt")
    state=unverified_ocr
    if ! grep -q '[[:alnum:]]' "$stem.txt"; then state=unreadable; fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$2" "$page" "${image%% *}" "${text%% *}" "$state" >> "$3/manifest.tsv"
done
