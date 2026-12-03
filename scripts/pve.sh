#!/usr/bin/env bash
# Proxmox VE API, authenticated with PROXMOX_TOKEN_ID/SECRET from .envrc (never printed).
#   pve.sh GET|POST|PUT|DELETE <path> [key=value ...]
# path is under /api2/json/, e.g. nodes/proxmox/network. Values are URL-encoded, so
# "net1=model=virtio,bridge=vmbr1" works. Host networking changes are staged until
# `pve.sh PUT nodes/<node>/network` applies them. Needs PROXMOX_HOST in .envrc.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f .envrc ] && { set -a; . ./.envrc >/dev/null 2>&1 || true; set +a; }
method=${1:?usage: pve.sh GET|POST|PUT|DELETE <path> [key=value ...]}
path=${2:?missing path}
shift 2
args=(-sk -H "Authorization: PVEAPIToken=${PROXMOX_TOKEN_ID:?}=${PROXMOX_TOKEN_SECRET:?}")
[ "$method" = GET ] && args+=(-G) || args+=(-X "$method")
for kv in "$@"; do args+=(--data-urlencode "$kv"); done
curl "${args[@]}" "https://${PROXMOX_HOST:?set PROXMOX_HOST in .envrc}:8006/api2/json/$path"
echo
