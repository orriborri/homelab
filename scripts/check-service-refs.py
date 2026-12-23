#!/usr/bin/env python3
"""Fails when a plaintext `<svc>.<ns>.svc[.cluster.local]` reference names no Service in the repo.

Known services: rendered Service objects, plus HelmReleases as `<release>.<namespace>` (most charts name
their main Service after the release). Others go in scripts/service-refs-allowlist.txt, one `svc.ns` per line.
Values inside SOPS-encrypted files are invisible to this check.
"""
import pathlib, re, subprocess, sys
import yaml

root = pathlib.Path(subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip())
known = {l.strip() for l in (root / "scripts/service-refs-allowlist.txt").read_text().splitlines()
         if l.strip() and not l.startswith("#")}

dirs = ["apps"] + sorted(str(p.parent.relative_to(root)) for p in (root / "infrastructure").rglob("kustomization.yaml"))
for d in dirs:
    r = subprocess.run(["kubectl", "kustomize", d], cwd=root, capture_output=True, text=True)
    if r.returncode:
        print(f"skip {d}: does not render on its own", file=sys.stderr)
        continue
    for doc in yaml.safe_load_all(r.stdout):
        if not doc:
            continue
        meta = doc.get("metadata", {})
        ns = meta.get("namespace", "default")
        if doc.get("kind") == "Service":
            known.add(f"{meta['name']}.{ns}")
        elif doc.get("kind") == "HelmRelease":
            spec = doc.get("spec", {})
            known.add(f"{spec.get('releaseName', meta['name'])}.{spec.get('targetNamespace', ns)}")

ref = re.compile(r"\b([a-z0-9-]+)\.([a-z0-9-]+)\.svc\b")
files = subprocess.check_output(["git", "ls-files", "apps", "infrastructure", "clusters"], cwd=root, text=True).split()
bad = 0
for f in files:
    if not f.endswith((".yaml", ".yml", ".rs", ".js", ".ts", ".py", ".toml", ".conf")):
        continue
    for n, line in enumerate((root / f).read_text(errors="ignore").splitlines(), 1):
        if "ENC[" in line:
            continue
        for svc, ns in ref.findall(line):
            if f"{svc}.{ns}" not in known:
                print(f"{f}:{n}: no Service {svc} in namespace {ns}")
                bad = 1
sys.exit(bad)
