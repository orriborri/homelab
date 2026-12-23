#!/usr/bin/env bash
# Per node: CPU and memory requests against what the scheduler can hand out, plus real usage.
# A pod whose requests do not fit stays Pending, which stalls Flux rollouts behind it, so run
# this before merging a change that adds or raises resource requests.
# usage: scripts/capacity.sh        exit 1 when a node has 95 % or more of its CPU requested
set -eu
if ! command -v kubectl >/dev/null 2>&1; then
  cd "$(dirname "$0")/.." && exec env NIX_PATH="${NIX_PATH:-nixpkgs=flake:nixpkgs}" nix-shell --run "scripts/capacity.sh" 2>&1 | grep -v 'unpacking'
fi
NODES=$(mktemp) PODS=$(mktemp) TOP=$(mktemp); trap 'rm -f "$NODES" "$PODS" "$TOP"' EXIT
kubectl get nodes -o json >"$NODES"
kubectl get pods -A -o json >"$PODS"
kubectl top nodes --no-headers >"$TOP" 2>/dev/null || : >"$TOP"
python3 - "$NODES" "$PODS" "$TOP" <<'PY'
import json, sys
def cpu(s): s = str(s); return int(s[:-1]) if s.endswith("m") else int(float(s) * 1000)
def mem(s):
    s = str(s); u = {"Ki": 1/1024, "Mi": 1, "Gi": 1024, "Ti": 1024*1024}
    for k, v in u.items():
        if s.endswith(k): return int(float(s[:-2]) * v)
    return int(float(s) / 2**20)
nodes = {n["metadata"]["name"]: n["status"]["allocatable"] for n in json.load(open(sys.argv[1]))["items"]}
req = {n: {"cpu": 0, "mem": 0, "top": []} for n in nodes}
for p in json.load(open(sys.argv[2]))["items"]:
    n = p["spec"].get("nodeName")
    if n not in req or p["status"].get("phase") not in ("Running", "Pending"): continue
    c = sum(cpu(x.get("resources", {}).get("requests", {}).get("cpu", 0)) for x in p["spec"]["containers"])
    m = sum(mem(x.get("resources", {}).get("requests", {}).get("memory", 0)) for x in p["spec"]["containers"])
    req[n]["cpu"] += c; req[n]["mem"] += m; req[n]["top"].append((c, p["metadata"]["namespace"] + "/" + p["metadata"]["name"][:38]))
use = {}
for line in open(sys.argv[3]):
    f = line.split()
    if len(f) >= 5: use[f[0]] = (f[1], f[3])
pending = []
full = False
print(f"{'node':24} {'cpu requested':>20} {'mem requested':>22}  usage (cpu, mem)")
for n, a in sorted(nodes.items()):
    ac, am = cpu(a["cpu"]), mem(a["memory"])
    rc, rm = req[n]["cpu"], req[n]["mem"]
    pc = 100 * rc / ac
    full |= pc >= 95
    print(f"{n:24} {rc:>6}m/{ac}m {pc:>4.0f}% {rm:>8}Mi/{am}Mi {100*rm/am:>3.0f}%  {use.get(n, ('?', '?'))[0]}, {use.get(n, ('?', '?'))[1]}")
    for c, name in sorted(req[n]["top"], reverse=True)[:4]:
        print(f"    {c:>5}m  {name}")
print("\nPending pods:", end=" ")
import subprocess
out = subprocess.run(["kubectl", "get", "pods", "-A", "--no-headers", "--field-selector=status.phase=Pending"], capture_output=True, text=True).stdout.strip()
print(out.replace("\n", "\n  ") if out else "none")
if full: print("\nA node has 95 % or more of its CPU requested: new requests may not schedule."); sys.exit(1)
PY
