#!/bin/zsh
# Throwaway spike (VOIC-29). Starts a public HTTPS tunnel for the phone page and the
# local server, prints the desk URL, and stops both on Ctrl-C. Extra args go to server.mjs
# (for example --type to type the text into the focused app).
set -e
cd "${0:A:h}"
[[ -d node_modules ]] || npm install --no-audit --no-fund
LOG=$(mktemp -t voic29-tunnel)
ssh -o StrictHostKeyChecking=accept-new -o ServerAliveInterval=30 -R 80:127.0.0.1:8787 nokey@localhost.run > "$LOG" 2>&1 < /dev/null &
TUNNEL=$!
trap 'kill $TUNNEL 2>/dev/null; rm -f "$LOG"' EXIT INT TERM
for i in {1..30}; do URL=$(grep -o 'https://[a-z0-9.-]*\.lhr\.life' "$LOG" | head -1); [[ -n $URL ]] && break; sleep 1; done
[[ -n $URL ]] || { echo "tunnel did not start:"; cat "$LOG"; exit 1; }
echo "Open http://localhost:8787/ in Chrome on this Mac and scan the QR code with your phone."
node server.mjs --public="$URL" "$@"
