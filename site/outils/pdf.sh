#!/bin/sh
# Fabrique whitepaper.pdf (en anglais) depuis whitepaper.html. À relancer après chaque changement
# du livre blanc. Il faut python3 et Google Chrome.
set -e
cd "$(dirname "$0")/.."
work=$(mktemp -d)
python3 -m http.server 39771 --bind 127.0.0.1 >/dev/null 2>&1 &
server=$!
trap 'kill $server; rm -rf "$work"' EXIT
sleep 1
google-chrome-stable --headless=new --user-data-dir="$work" --lang=en --accept-lang=en \
  --no-pdf-header-footer --virtual-time-budget=5000 --print-to-pdf=whitepaper.pdf \
  http://127.0.0.1:39771/whitepaper.html 2>/dev/null
