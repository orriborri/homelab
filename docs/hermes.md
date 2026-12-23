# Hermes Agent

For the new shared knowledge store, ownership boundaries and rollout status,
see [Second brain](second-brain.md). Pasta setup is independent of Hermes startup.

Hermes runs in the `hermes` namespace with its web dashboard enabled. Dashboard
credentials are in the SOPS-encrypted `apps/hermes/secrets.yaml`. Its configured
inference provider is OpenAI Codex; no messaging accounts are configured.

The initial installation was applied directly to the cluster on 2026-11-10 and
adopted by Flux on 2026-11-11. Flux now reconciles the Hermes workload from this
repository.

## Deployment

Since 2026-12-08 Hermes runs on its own Proxmox VM instead of in Kubernetes.
Host details are in the private `infra-docs` network inventory.

- VM 204 `hermes` on `proxmox2`: Debian 13 cloud image, 2 vCPU, 4 GiB RAM,
  20 GiB `local-lvm`, starts on boot. Address `192.168.10.110` (Homelab VLAN),
  reserved in UniFi. SSH as `hermes@` with the admin key from cloud-init.
- Docker Compose in `/srv/hermes`: `compose.yaml`, `secrets.env` (root, `0600`)
  and `data/`, mounted as `/opt/data` (configuration, credentials, sessions,
  SQLite databases, memories, skills, workspace). Same image, environment and
  health check as the old Deployment; the dashboard listens on `:9119`, the API
  on loopback only.
- `secrets.env` is generated from the SOPS Secrets `apps/hermes/secrets.yaml`
  and `second-brain-mcp` (`PASTA_MCP_TOKEN`). They stay in this repository as
  the source of truth; Flux still applies them but nothing in the cluster uses
  `hermes-secrets`.
- `hermes.orriborri.com` still goes through the `private` ingress
  (`192.168.11.99`). The `hermes` Service has no selector; its EndpointSlice
  points at the VM. cert-manager issues `hermes-tls` as before.
- The Pasta MCP is a MetalLB LoadBalancer at `192.168.11.7:8000`, guarded by
  its bearer token. Traffic is plain HTTP on the LAN.
- The old `hermes-data` PVC is kept (prune disabled) as a rollback copy of the
  state at the move. It is no longer updated.

Lost in the move: in-cluster `kubectl` (ServiceAccount `hermes-observer`), the
second-brain read mounts, and the prepared, never-enabled Bilder NAS overlay.

To change a secret: `sops apps/hermes/secrets.yaml`, regenerate
`/srv/hermes/secrets.env` on the VM, then `sudo docker compose up -d` there.

## GitHub access

The image has no `gh`. The VM installs it from Debian and mounts
`/usr/bin/gh` into the container. Hermes strips `GH_TOKEN` from terminal
subprocesses, so `/opt/data/home/.config/gh` holds a native login made with
`gh auth login --with-token` from the scoped token (owned by UID 10000, mode
`0600`), and `GH_CONFIG_DIR` points there. Rerun that login after rotating the
token. Verified 2026-12-08: `gh repo view orriborri/homelab` succeeds as UID
10000 with `GH_TOKEN` unset.

The token is a fine-grained PAT for resource owner `orriborri`, limited to the
`homelab` repository, with Contents, Issues and Pull requests read/write. Do
not grant organization, administration, actions or workflow permissions.

## Dashboard credentials

Independent random dashboard and API credentials were generated and encrypted
with the public component of Flux's existing SOPS key. The temporary private
keyring used to obtain the public key was removed after encryption. No existing
cluster credentials were changed.

The initial username and password are in `/tmp/hermes-setup/dashboard-login.txt`
on the setup computer (mode `0600`). Save them in your password manager; this
temporary file is not a backup. Use [SOPS](sops.md) for future Secret edits.
`apps/hermes/secrets.yaml.example` documents the expected fields.

If the temporary login file is gone, a cluster administrator can recover the
dashboard password from the existing Secret:

```sh
kubectl --kubeconfig .talos-local/kubeconfig -n hermes get secret hermes-secrets -o go-template='{{index .data "HERMES_DASHBOARD_BASIC_AUTH_PASSWORD" | base64decode}}{{"\n"}}'
```

For rotations, generate independent random values for `API_SERVER_KEY`, the
dashboard password, and `HERMES_DASHBOARD_BASIC_AUTH_SECRET`, for example with
`openssl rand -hex 32`. The API key must be at least 16 characters.
For Telegram later, add `TELEGRAM_BOT_TOKEN` and an explicit
`TELEGRAM_ALLOWED_USERS` list of numeric user IDs; polling needs no public endpoint.

The real encrypted Secret is included in `apps/hermes/kustomization.yaml`; the
sample file is not. Local Kustomize rendering preserves ciphertext and must not
be applied directly to the cluster without decrypting the Secret. Flux decrypts
it with `flux-system/sops-gpg`.

For later changes, follow the secret steps under [Deployment](#deployment). Hermes also stores
credentials edited in its dashboard or CLI in `/opt/data/.env`; values in that
file override the process environment. Avoid configuring the same key in both
places, and remove an obsolete persisted override before rotating a SOPS key.

## Choose a model

The active provider is OpenAI Codex and the configured model is `gpt-6-luna`.
The stored account credential returned a successful model response through the
Hermes CLI on 2026-11-15. Send a short dashboard message to verify the browser
chat flow as well.

### Connect a ChatGPT account for Codex models

Hermes has a built-in `openai-codex` provider. From the homelab workspace, run:

```sh
ssh -t hermes@192.168.10.110 sudo docker exec -it hermes-hermes-1 hermes model
```

Choose **ChatGPT or Codex Subscription**, complete the browser/device-code
sign-in, and choose a model from the account's offered catalog. OpenAI requires
device-code authentication to be enabled in the personal account's security
settings or the managed workspace permissions when using that flow.

The installed release also supports an explicit headless OAuth login:

```sh
ssh -t hermes@192.168.10.110 sudo docker exec -it hermes-hermes-1 hermes auth add openai-codex --type oauth --no-browser
```

Then use `hermes model` to select the provider and model. The profile's
credentials and model configuration remain on `/opt/data`, on the VM disk.
After signing in, send a short dashboard message to verify actual model access;
successful login alone does not establish entitlement to every listed model.

This selects Codex models for Hermes's own agent loop. Using Codex CLI/app-server
as the coding runtime is a separate optional integration; it is not enabled here.

`/opt/data/config.yaml` on the VM is authoritative. Use `hermes config` or the
dashboard to change it. Do not delete it to apply a routine change.

## Access and verify

```sh
ssh hermes@192.168.10.110 sudo docker compose -f /srv/hermes/compose.yaml ps
```

Open <https://hermes.orriborri.com> and sign in with the saved dashboard
credentials. `http://192.168.10.110:9119` also works on the LAN, behind the same login. To check the login gate through the private ingress:

```sh
curl --fail --silent https://hermes.orriborri.com/api/status |
  python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["auth_required"] is True and "basic" in d["auth_providers"]; print("dashboard authentication enabled")'
```

The startup/liveness checks verify the gateway's `/health` response; readiness
checks the dashboard's `/api/status`. These prove the services are listening,
not that a provider key works. Send a short chat message after setup and verify
the chosen provider responds. For Telegram, verify your own account can chat and
an account outside the allowlist cannot. After a pod restart, confirm the
configuration and a test memory survive a container restart.

Use `ssh -t hermes@192.168.10.110 sudo docker exec -it hermes-hermes-1 hermes setup` if interactive
setup is needed. The image's `hermes` shim drops the command to the runtime user.

### Reverse proxy settings

`dashboard.public_url` is `https://hermes.orriborri.com`. The existing persistent
configuration was updated without replacing other settings; its previous copy
is `/opt/data/config.before-hermes-hostname.yaml`.

`dashboard.trusted_proxies` lists the three Talos node addresses
(`192.168.10.21` to `.23`): traffic from the ingress controller to the VM leaves
the cluster masqueraded to its node's address. This lets Hermes recognize HTTPS
and set Secure session cookies. Update the list if nodes change. The config
before the move is `/opt/data/config.before-vm.yaml`.

### Initial live verification (2026-11-10)

- The 10 GiB iSCSI PVC is Bound and the replacement pod reached `1/1 Ready`.
- A pod replacement preserved a test workspace file and the exact configuration
  hash. The test marker was removed after verification.
- `/api/status` reported `auth_required: true` and the `basic` auth provider.
- Anonymous access redirected to sign-in. The generated credentials successfully
  authenticated via `/auth/password-login`; the dashboard HTML and application
  bundles returned HTTP 200. Browser automation was unavailable, so this was an
  HTTP login check rather than an interactive browser test.
- No model inference was tested because no provider is connected yet.

### Private hostname verification

- `hermes.orriborri.com` resolves through its DNS-only A record to the private
  ingress at `192.168.11.99`.
- `hermes-tls` is Ready with a valid Let's Encrypt certificate.
- HTTP redirects to HTTPS. Password login, dashboard HTML, and application
  bundles were verified through the normal HTTPS hostname.
- Authentication cookies use the `__Host-` prefix and Secure/HttpOnly flags.

### Chat setup verification (2026-11-15)

- The Hermes pod was `1/1 Running` with zero restarts, its PVC was Bound, and
  the Flux Kustomization reported Ready.
- A single CLI connectivity prompt returned `Hermes is ready.` with exit code
  zero, confirming inference through the configured provider.
- Browser chat and messaging-channel delivery remain unverified.

## State and recovery

Back up the complete Hermes data volume before image upgrades or configuration
migrations. For a consistent file backup, stop the container first so SQLite
and its sidecars are captured together. The VM disk is on `local-lvm` without replication. Reverting the image does not reverse data migrations.

## Upstream references

- [Hermes v0.23.1](https://github.com/NousResearch/hermes-agent/releases/tag/v0.23.1)
- [Configuration at v0.23.1](https://github.com/NousResearch/hermes-agent/blob/v0.23.1/cli-config.yaml.example)
- [Docker runtime](https://hermes-agent.nousresearch.com/docs/user-guide/docker)
- [Dashboard authentication](https://hermes-agent.nousresearch.com/docs/user-guide/features/web-dashboard)
- [Telegram setup](https://hermes-agent.nousresearch.com/docs/user-guide/messaging/telegram)
- [Hermes model providers](https://hermes-agent.nousresearch.com/docs/integrations/providers)
- [OpenAI headless authentication](https://learn.chatgpt.com/docs/auth#login-on-headless-devices)
- [Agent Sandbox Hermes example](https://agent-sandbox.sigs.k8s.io/docs/use-cases/examples/hermes-agent/)

The Agent Sandbox example uses a `Sandbox` CRD and requires its controller. Its
sample manifest does not select a gVisor or Kata runtime. Adopting that lifecycle
controller is a separate migration that must preserve the existing 10 GiB data
volume and dashboard authentication; it does not change this private hostname.
