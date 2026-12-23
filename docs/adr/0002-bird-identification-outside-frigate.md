# 0002: Identify birds in our own service, not in Frigate

- Status: Accepted
- Date: 2026-12-12
- Related issue: https://github.com/orriborri/homelab/issues/625

## Context

Frigate 0.18 can name a bird's species with a built-in classifier. On the feeder it named
two Great Tits correctly but called a blackbird a "Northern Mockingbird": the model is trained
on iNaturalist 2017 data that leans North American, misses several Finnish feeder birds
(willow tit, crested tit), and cannot be retrained without upgrading or swapping model files.
Its labels also live inside Frigate, where they are hard to keep, correct or reuse.

## Decision

Frigate only watches the camera and produces a **crop** for each **visit**. Our own Rust bird
service (grown from `bird-counter`) stores every crop with its metadata on the NAS, shows it on its
own web page, and records **identifications**: by hand first, with species buttons and a free-text
fallback, and later with suggestions from a model of our choosing. Frigate's bird classifier stays
disabled.

Amended 2026-12-13 (#669): identification was first planned through a Discord bot; a web page in
the bird service replaced it for now (no bot, no message limits). Discord may return for
notifications only.

## Alternatives considered

- **Keep Frigate's classifier and translate its labels into Finnish:** keeps the wrong species
  and the missing ones; only the names change.
- **Custom classification in Frigate 0.17+:** trains inside Frigate, but labels and training
  data stay locked in Frigate's database and UI.
- **Replace Frigate entirely with the Rust service:** video decoding, motion and object detection
  are a large project; Frigate already does them.

## Consequences

- Every visit starts as an **unknown visit** until someone identifies it.
- Crops and identifications become our own data (NAS + InfluxDB), usable to judge or train a
  model later.
- The bird service now depends on Frigate's event and snapshot APIs; a Frigate upgrade that
  changes them breaks it.
- Needs a web page in the bird service (private ingress) and a working NAS share.
