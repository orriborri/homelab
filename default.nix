{ pkgs ? import (fetchTarball "https://github.com/NixOS/nixpkgs/archive/2786a2a72088ecf32aea5b3ec52099e6a7cff78f.tar.gz") {} }:

pkgs.mkShell {
  name = "homelab";
  buildInputs = with pkgs; [
    # Kubernetes
    kubectl
    kustomize
    kubernetes-helm
    fluxcd
    talosctl
    k9s
    kubectx
    stern
    kubeconform
    cmctl
    kubectl-cnpg

    # Secrets
    gnupg
    sops

    # General
    bashInteractive
    # wrapped: pre-commit's python deps propagate pytestCheckHook, which spams every nix-shell run.
    # PYTHONPATH: this nixpkgs' virtualenv imports packaging without declaring it; hook envs fail to build otherwise.
    (writeShellScriptBin "pre-commit" ''
      PYTHONPATH=${python3Packages.makePythonPath [ python3Packages.packaging ]} exec ${pre-commit}/bin/pre-commit "$@"
    '')
    git
    jq
    yq-go
    go
  ];

  shellHook = ''
    export KUBECONFIG="''${KUBECONFIG:-$PWD/kubeconfig}"
    export TALOSCONFIG="''${TALOSCONFIG:-$PWD/_out/talosconfig}"
  '';
}
