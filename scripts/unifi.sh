#!/usr/bin/env bash
# UniFi Network API on the UDM, authenticated with UNIFY_TOKEN from .envrc (never printed).
#   unifi.sh GET <path>                 path under /proxy/network/api/s/default/, e.g. rest/networkconf
#   unifi.sh PUT|POST|DELETE <path> [json]
#   unifi.sh -2 GET <path>              v2 API (/proxy/network/v2/api/site/default/), e.g. firewall/zone
# A PUT to rest/... is read back and fails (exit 1) when the controller answered ok but ignored a field.
# The v2 API is not read back. Needs UNIFI_HOST, or UNIFI_URL for a full base URL, in .envrc.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f .envrc ] && { set -a; . ./.envrc >/dev/null 2>&1 || true; set +a; }
base=${UNIFI_URL:-https://${UNIFI_HOST:?set UNIFI_HOST in .envrc}}
api=/proxy/network/api/s/default
if [ "${1:-}" = -2 ]; then api=/proxy/network/v2/api/site/default; shift; fi
method=${1:?usage: unifi.sh [-2] GET|PUT|POST|DELETE <path> [json]}
path=${2:?missing path}
body=${3:-}

call() { # method path [body]
  local args=(-sk -H "X-API-KEY: ${UNIFY_TOKEN:?set UNIFY_TOKEN in .envrc}" -X "$1")
  [ -n "${3:-}" ] && args+=(-H 'Content-Type: application/json' --data "$3")
  curl "${args[@]}" "$base$api/$2"
}

call "$method" "$path" "$body"
echo
if [ "$method" = PUT ] && [ "$api" = /proxy/network/api/s/default ] && [[ $path == rest/* ]]; then
  python3 -c '
import json, sys
sent = json.loads(sys.argv[1]); got = json.loads(sys.argv[2])["data"][0]
bad = {k: [v, got.get(k)] for k, v in sent.items() if got.get(k) != v}
if bad:
    sys.exit("NOT APPLIED, the controller ignored these fields (sent, now): " + json.dumps(bad))
' "$body" "$(call GET "$path")"
fi
