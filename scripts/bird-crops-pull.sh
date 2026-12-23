#!/usr/bin/env bash
# Copies every bird crop and its JSON from the NAS to a local folder, read-only, for experiments
# with the suggestion model. The bird-service image is distroless (no tar), so a throwaway busybox
# pod mounts the same PVC read-only and streams a tar out; it is deleted on exit.
# usage: scripts/bird-crops-pull.sh <dest-dir>      (needs kubectl: run inside `nix-shell`)
set -euo pipefail
dest=${1:?usage: $0 <dest-dir>}
pod=bird-crops-pull-$$
mkdir -p "$dest"
trap 'kubectl delete pod "$pod" -n default --wait=false >/dev/null 2>&1 || true' EXIT
kubectl apply -f - >/dev/null <<YAML
apiVersion: v1
kind: Pod
metadata: {name: $pod, namespace: default}
spec:
  restartPolicy: Never
  securityContext: {runAsUser: 65532, runAsNonRoot: true, seccompProfile: {type: RuntimeDefault}}
  containers:
  - name: c
    image: busybox:1.37
    command: [sleep, "1800"]
    securityContext: {allowPrivilegeEscalation: false, capabilities: {drop: [ALL]}}
    resources: {requests: {cpu: 10m, memory: 32Mi}, limits: {memory: 128Mi}}
    volumeMounts: [{name: nas, mountPath: /share, readOnly: true}]
  volumes: [{name: nas, persistentVolumeClaim: {claimName: bird-crops, readOnly: true}}]
YAML
kubectl wait --for=condition=Ready "pod/$pod" -n default --timeout=120s >/dev/null
# the PVC is the whole HomeLab share; the visits are under birds/
kubectl exec -n default "$pod" -- tar -C /share/birds -cf - . | tar -C "$dest" -xf -
echo "$(find "$dest" -name '*.json' -not -path '*/models/*' | wc -l) visits in $dest"
