#!/usr/bin/env bash
# One automatic Word-conversion round: WASI check as JSON, apply, recount.
set -uo pipefail
cd "$(dirname "$0")/.."
. wasm/env.sh
"$CARGO" check -p imre-runtime --target wasm32-wasip1 --message-format=json 2>/dev/null > wasm/last-check.json
python3 wasm/tools/fix_words.py < wasm/last-check.json
