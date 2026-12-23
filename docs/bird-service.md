# Bird service

The feeder's identification pages (birds.orriborri.com): Frigate crops visits, a model suggests species, a person labels them. Rust (axum). Source in `apps/frigate/counter/` (the folder is named for the old counter, not "bird"); every page is built in `src/web.rs` and every page shares `shell()` and its stylesheet.

## Run and test

- Tests: `cargo test --manifest-path apps/frigate/counter/Cargo.toml`. They run on pull requests (`app-tests`) and again before the image is built (`bird-counter-image`).
- The default Rust can be older than `Cargo.lock` needs ("requires rustc 1.9x"). Use a newer installed toolchain: `RUSTUP_TOOLCHAIN=1.100.1 cargo test ...` (`rustup toolchain list`).
- In a worktree, share the main checkout's build cache: `CARGO_TARGET_DIR=/home/orre/infra/homelab/apps/frigate/counter/target`. A fresh `target/` is about 2.3 GB and fills the scratch disk quota.
- Real crops for model experiments: `scripts/bird-crops-pull.sh <dir>` (inside `nix-shell`) copies every visit's crop and JSON from the NAS, read-only.
- The stylesheet and HTML are `format!` strings: CSS and JS braces are doubled (`{{ }}`).

## See the page with real data shapes

`apps/frigate/counter/demo/run.sh` starts the service on 146 generated visits, without the NAS, InfluxDB, Frigate or the model, at http://127.0.0.1:8099. Visits for the last 29 days make the species ordering real; today has three waiting visits (a strong guess, a weak guess, none). Saving an answer works, so the "Tallennettu" flow can be driven end to end. The unreachable Frigate raises the "Frigate ei vastaa" banner; that is expected in the demo. A NAS outage has its own banner ("NAS ei vastaa"), and only that one blocks saving.

Check a change at phone size (412 px wide) as well as desktop: header height, buttons 44 px high, no horizontal overflow on `/tilastot`.

## Deploy

Merging a change under `apps/frigate/counter/` builds an image (`bird-counter-image`, tagged with the commit). It is not live until its pin in `apps/frigate/frigate.yaml` is bumped to `ghcr.io/orriborri/homelab-bird-counter:<commit>@sha256:<digest>`. The digest is the last line of the run's "Publish image" step (`gh run view <run> --log | grep 'homelab-bird-counter@sha256'`). Open the bump as its own PR (`chore(birds): deploy ...`), then check `kubectl rollout status deploy/bird-service`.

The image is built from `main`, so it carries whatever dependency updates have landed since the last pin.

## Small birds stop appearing

Check the camera framing before the threshold. Frigate's motion filter (`contour_area` in `apps/frigate/config.yml`) is tuned for one framing: 25 suits the 3x-zoomed phone view of 12 Dec, where a tit gives about 80 px of motion. If the phone zooms out or moves, small birds fall under it while large ones (blackbird) still pass.

`scripts/bird-framing.py` prints per day the event count and how large birds look. A count that collapses on one day while the median box shrinks points at the framing, not at the birds. On 2026-12-15 around 12:45 a blackbird's box went from a median 5.2 % of the frame to 1.2 % and the small birds disappeared. Restore the zoom: a bigger bird also gives a crop large enough to identify. Lowering `contour_area` only tracks the small birds as tiny crops.

The script reads Frigate through a port-forward: `NIX_PATH=nixpkgs=flake:nixpkgs nix-shell --run 'kubectl port-forward svc/frigate 15000:80 -n default'`.

## Nightly retraining

Every night after 03:00 Helsinki time (or soon after a start, if that night's run is missing) the service trains a new last layer for the iNat model on every answered crop (`src/train.rs`). It uses the iNat model's 1280 pooled features and runs inside the service: there is no separate job and no file to publish. The candidate, the model in use and the plain iNat model are each scored on the answers the model in use has not learned from yet. The candidate is scored with a day held out at a time, because the crops of one bird on one day are near-duplicates. The winner has the best first-guess hit rate averaged over species, so a rare species counts as much as a great tit; a tie goes to the newer model. Training weighs species equally too. Waiting visits then get new suggestions from the winner. Answered visits keep theirs, for the Grafana accuracy panels.

Results live next to the day folders on the NAS: `models/live.json` holds the trained head in use (no file means iNat is in use) and `models/runs.json` holds every night's scores. `/tilastot` shows both. Delete `models/live.json` and restart to go back to iNat.

A trained model can only suggest species that have answers: a new visitor gets one of the known ones until it has been answered and the next night has run.

First run, on 2026-12-20's 705 answers: iNat 48 % first guess (74 % in its top 3), retrained 89 % (98 %).

## Check the masks

Frigate only looks for birds where there is motion outside the masks (`motion.mask` in `apps/frigate/config.yml`, in pixels of the 1280x720 detect frame). The phone has moved more than once, so check the masks against a current frame: with the port-forward above, `scripts/frigate-mask-overlay.py` writes `frigate-masks.svg`, the newest bird event's full daylight frame with the live masks in red. The feeder, the birds perched on its roof and sides, and the post with room for a woodpecker on it must stay unmasked.

The phone's zoom and pan are IP Webcam settings: `curl http://192.168.1.190:8080/status.json` shows `zoom`, `crop_x`, `crop_y`. `/settings/zoom?set=N` changes the zoom, but only to one of the steps listed under `status.json?show_avail=1` (100, 107, ... 212, ...); any other value is accepted and ignored.

The config lives in `apps/frigate/config.yml`. Kustomize names its ConfigMap after a hash of the content, so a change rolls the Frigate pod by itself.
