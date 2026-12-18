# Bird service

The feeder's identification pages (birds.orriborri.com): Frigate crops visits, a model suggests species, a person labels them. Rust (axum). Source in `apps/frigate/counter/` (the folder is named for the old counter, not "bird"); every page is built in `src/web.rs` and every page shares `shell()` and its stylesheet.

## Run and test

- Tests: `cargo test --manifest-path apps/frigate/counter/Cargo.toml`. They run on pull requests (`app-tests`) and again before the image is built (`bird-counter-image`).
- The default Rust can be older than `Cargo.lock` needs ("requires rustc 1.9x"). Use a newer installed toolchain: `RUSTUP_TOOLCHAIN=1.100.1 cargo test ...` (`rustup toolchain list`).
- The stylesheet and HTML are `format!` strings: CSS and JS braces are doubled (`{{ }}`).

## See the page with real data shapes

`apps/frigate/counter/demo/run.sh` starts the service on 146 generated visits, without the NAS, InfluxDB, Frigate or the model, at http://127.0.0.1:8099. Visits for the last 29 days make the species ordering real; today has three waiting visits (a strong guess, a weak guess, none). Saving an answer works, so the "Tallennettu" flow can be driven end to end. An unreachable Frigate raises the "NAS ei vastaa" banner: that is the sync loop treating any failure as a NAS failure, not a demo fault.

Check a change at phone size (412 px wide) as well as desktop: header height, buttons 44 px high, no horizontal overflow on `/tilastot`.

## Deploy

Merging a change under `apps/frigate/counter/` builds an image (`bird-counter-image`, tagged with the commit). It is not live until its pin in `apps/frigate/frigate.yaml` is bumped to `ghcr.io/orriborri/homelab-bird-counter:<commit>@sha256:<digest>`. The digest is the last line of the run's "Publish image" step (`gh run view <run> --log | grep 'homelab-bird-counter@sha256'`). Open the bump as its own PR (`chore(birds): deploy ...`), then check `kubectl rollout status deploy/bird-service`.

The image is built from `main`, so it carries whatever dependency updates have landed since the last pin.
