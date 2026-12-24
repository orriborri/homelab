---
name: bird-stats-charts
description: Proposing, reviewing or building charts for the bird service's Tilastot page (apps/frigate/counter, stats() and model_card() in web.rs). Lists the data traps in the visit history and the chart ideas already rejected, with why.
---

# Charts for the bird feeder stats page

Read this before pitching or building a chart for `/tilastot`. Every chart answers one question the owner asks at the window ("what is coming to the feeder?"), on a 412 px phone, from data that exists. Check each number against the visit JSON (`scripts/bird-crops-pull.sh` copies it); the page and a pitch must agree.

## Data traps

Facts about the visit history that the code does not show:

- **Framing breaks.** The phone camera's view changed on 12–13 Dec (crop sizes drop by a third), on 15 Dec (zoomed out: small birds mostly missed until 21 Dec) and on 21 Dec (zoomed back in). Counts are not comparable across these breaks. Group by period, mark the breaks, and never join a line or fit a trend across them.
- **Test photos.** The two visits on 7 Dec (20:34 local) are the pipeline's photo test, not birds. Leave them out of time-of-day and daily charts.
- **Answer timestamps before 15 Dec are not answering behaviour.** On 14 Dec the first Ryhmät bulk session, the NAS-incident restore (restored answers get a new `at`) and the backlog from before the identify page existed all landed within an hour (154 first answers in one minute). `identification.at` and `history[].at` say when, not how fast, until 15 Dec.
- **What the page counts.** Unanswered visits count as "tuntematon"; "ei lintu" answers are not visits (so 12 Dec shows 293, not 295). A chart that claims "today is low because birds are unlabelled" is wrong.
- **Bursts are crops, not birds.** One bird can be cropped several times, and several birds are separate visits. Say "käyntiä", never "lintua". Overlapping tracks make `departure` the end of a track, not a bird leaving; use medians, and check single days (12 Dec holds 14 of the 15 visits over 60 s).
- **Suggestions are from the model of that day.** Stored suggestions on answered visits predate the nightly retrained model, so their hit rate is the old model's. A nightly score in `models/runs.json` is not live accuracy.
- **Weather is in InfluxDB, not the visits.** Use the measured FMI data: bucket `birds`, measurement `weather`, tag `station=101028` (Porvoo Harabacka, the nearest full station), hourly from 1 Dec, written by the bird service (`src/weather.rs`). Fields: `t2m` (°C), `ws_10min`, `wg_10min` (m/s), `wd_10min`, `rh`, `r_1h` (mm), `snow_aws` (cm), `p_sea`, `n_man` (cloud, oktas), `vis`, `wawa`. A missing value is a missing field, not 0. Bucket `homeassistant`, `entity_id` `forecast_home` is a met.no forecast for the home location; prefer FMI. `rtl433` has no usable outdoor sensor (its sub-zero readings are a misdecoded WH5 and car tyre sensors). The weather turned from cold and snowy (−2 to −8 °C, 12–15 Dec) to mild and rainy (0–4 °C) on the same day as the 15 Dec framing break, so the visit drop cannot be put on either. Show weather beside the counts as context; claim a weather effect only within one framing period. Grafana "Lintulauta" already draws hourly temperature against visits.
- **No other data exists.** No food level, individual birds or second camera. 8–11 Dec has no visits because the pipeline was not running yet. Days without visits cannot tell "camera off" from "no birds": draw gaps, not zeros.

## Rejected ideas

Each was pitched and rejected. Build the alternative instead.

- **A queue-over-time line ("Tunnistamatta jonossa", peak "580 odottaa 14.12.").** It drew the 14 Dec bulk session, restore and backlog as the owner's working pattern. Tilastot is about the birds; leave the owner's labelling pace off it. If waiting time ever matters, use only visits from 15 Dec on and say each batch is one sitting.
- **Per-species "wrong first answers" bars ("Väärät ensimmäiset arviot").** 35 of the 40 changed answers are one batch of accepted model guesses ("naakka" for blackbirds) corrected the same day, so the chart reads as the owner's mistakes. Show the model's confusions instead: per answered species, the model's most common wrong top guesses.
- **A species-mix bar chart over the whole period ("Kuka käy ruokinnalla").** It repeats the "Lajit, 30 päivää" table's counts and bars. Add to that table (per-species sparklines, an hour strip) rather than drawing it again.
- **A rarity table with a fixed "≤ 5 visits" cut and times like "13:xx".** The times were not computed, and the cut flips with one extra visit (käpytikka has 6). Name it "harvoin nähty", give the species' count so far, compute every time, and say absence after 14 Dec may be the camera.
- **Distinct species per day, and "who follows whom" sequences.** Both were checked by the pitchers and dropped: species per day tracks visit volume, and the strongest pairing is 1.1× a shuffled baseline.
