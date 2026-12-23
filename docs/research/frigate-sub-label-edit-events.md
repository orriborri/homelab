# Research: how a sub_label edited in Frigate's UI can reach InfluxDB

Researched 2026-12-06 for issue #628. Frigate facts are from source tag `v0.16.4`
(commit `4131252a3ba4544bf7cb1468bf30bdfd932e2489`) of
https://github.com/blakeblackshear/frigate. The cluster runs `frigate:0.16.0`
(`apps/frigate/frigate.yaml`); `frigate/api/event.py` and
`frigate/track/object_processing.py` show no sub_label or publish changes between
`v0.16.0` and `v0.16.4`. Paths below are relative to that repo. Nothing was
exercised against the live Frigate.

## Answer

Editing the sub_label of an **ended** event publishes **nothing** on MQTT or the
websocket. No `frigate/events` message, no `frigate/tracked_object_update` message,
and no `frigate/reviews` message. Frigate only writes the new value to its SQLite
database. The bird-counter cannot listen for the edit. It must **poll the HTTP API**
(`GET /api/events`), on port 5000 (no auth) or 8971 (auth).

## 1. The UI uses `POST /api/events/<id>/sub_label`

- `web/src/components/overlay/detail/SearchDetailDialog.tsx` (`handleSubLabelSave`,
  line ~508) posts `{camera, subLabel, subLabelScore}` to
  `api/events/${search.id}/sub_label`. A manual label gets score `1.0` unless the
  event already had a `sub_label_score`. An empty string clears the label.
- `frigate/api/event.py` `set_sub_label` (line ~1060): the route needs role `admin`.
  It checks that the event exists in the DB or as a live tracked object. Then it
  only does `event_metadata_updater.publish(EventMetadataTypeEnum.sub_label,
  (event_id, sub_label, score))`. That is Frigate's **internal** ZMQ bus, not MQTT.

## 2. What happens with that internal message

`frigate/track/object_processing.py`:

- The main loop (line ~688) reads the internal sub_label topic and calls
  `set_sub_label(event_id, sub_label, score)` (line ~330).
- `set_sub_label`:
  - If the object is still tracked, it sets `tracked_obj.obj_data["sub_label"] =
    (sub_label, score)`. The next `frigate/events` `update` or `end` message for
    that object carries the new value, as for any other attribute change.
  - If the DB row exists, it sets `Event.sub_label`, sets `data.sub_label_score` and
    saves. It updates `Timeline.data.sub_label`.
  - It rebuilds the **ended** review segment that contains the event
    (`objects` gets `bird-verified`, `sub_labels` gets the label). It sends this as
    `UPSERT_REVIEW_SEGMENT` to the dispatcher. The source comment says "manually
    updating a sub_label from the UI is only possible for ended tracked objects".
- `frigate/comms/dispatcher.py` `handle_upsert_review_segment` (line ~113) only runs
  `ReviewSegment.insert(...).on_conflict(...)`. It does not publish. The
  `frigate/reviews` MQTT messages come only from `frigate/review/maintainer.py` while
  a segment is live.
- `frigate/events` messages are published only from the tracked-object `update` and
  `end` callbacks (`object_processing.py` lines ~103-146). An ended object no longer
  has those callbacks.

So for an ended event the only trace is in the DB: `Event.sub_label`,
`Event.data.sub_label_score`, Timeline and ReviewSegment. Nothing goes out on MQTT or
the websocket. The dispatcher sends one stream to both.

## 3. `frigate/tracked_object_update` is not used for sub_labels

`docs/docs/integrations/mqtt.md` § `frigate/tracked_object_update` lists the types
`description` (GenAI), `face` and `lpr`. The publishers in source:

- face: `frigate/data_processing/real_time/face.py` (line ~309)
- LPR: `frigate/data_processing/common/license_plate/mixin.py` (line ~1530)
- GenAI description: `frigate/comms/dispatcher.py` (line ~132)

The manual sub_label endpoint does not publish it. The bird classifier does not
publish it either.

## 4. Bird classification versus face and LPR (0.16)

`frigate/data_processing/real_time/bird.py` (line ~159) only publishes
`EventMetadataTypeEnum.sub_label, (id, label, score)` on the same internal bus. It
does this when the score passes `classification.bird.threshold` and beats the
previous score for that object. It runs while the object is tracked. Its sub_label
therefore shows up in later `frigate/events` `update`/`end` payloads as
`"sub_label": ["<species>", <score>]`. That is the `[name, score]` form in the MQTT
docs example and in `TrackedObject.to_dict` (`frigate/track/tracked_object.py` line
~365). Face and LPR use the same internal path and also emit a
`tracked_object_update`. Bird classification does not. The counter already reads
`after.sub_label` on `end`, so it catches classifier labels set before the object
ends. It will never see manual edits made after the end.

## 5. Reading sub_labels after the fact: `GET /api/events`

`frigate/api/event.py` `events()` with `frigate/api/defs/query/events_query_parameters.py`:

- Useful filters: `labels=bird`, `cameras=<cam>`, `after=<unix>` and
  `before=<unix>`, `in_progress=0` (ended only), `limit` (default **100**),
  `sort=date_asc|date_desc` (default `start_time` desc).
- `sub_labels=a,b` filters by sub_label. The value `None` matches unlabeled events,
  so `sub_labels=None` lists the events that still need a manual label.
- `after` and `before` filter on **`start_time`**, not on any modified time. Frigate
  has no "updated since" field, so a manual edit does not change anything a poller
  could use as a cursor.
- Each row includes `id`, `label`, `sub_label` (a plain **string** from the DB
  column, not `[name, score]`), `start_time`, `end_time`, `camera`, `data` (which
  includes `sub_label_score`). The counter's parser already accepts a string or
  `[name, score]`.
- `GET /api/events/<id>` returns one event.

Auth (`docs/docs/configuration/authentication.md`): port `8971` is the
authenticated UI and API (JWT or proxy headers, roles enforced). Port `5000` is the
"internal unauthenticated UI and API", meant for in-cluster integrations. All
requests there are treated as admin. Reads on 5000 need no credentials. Keep 5000
off the ingress.

## What the bird-counter could do

1. Keep the MQTT `end` path for live writes, using the classifier label or none.
2. Add a poll, for example every few minutes, of `GET
   /api/events?labels=bird&in_progress=0&after=<now - N days>&limit=<big>` on port
   5000. Compare each event's `sub_label` with what was last written for that event
   `id`. Re-write the point when it changed. If the point has the same measurement,
   tags and timestamp (for example the event `end_time`), InfluxDB overwrites it.
   Today `species` is a **tag** (`bird_visit,species=...,camera=...` in
   `apps/frigate/counter/src/main.rs`). Re-writing with a new species makes a
   second series, so the `unknown` point stays. Fix options: delete the old point
   with the InfluxDB v2 delete API (its predicates take tags and `_measurement`,
   not fields, so use `species` + `camera` + the exact timestamp), move species to
   a field, or make `event_id` a tag. That is a design decision for the follow-up
   ticket.
3. The look-back window N bounds how late an edit can be and still count. Edits to
   older events are missed unless the window grows.

Unverified: behaviour against the live 0.16.0 pod, and whether the
`limit`/time window holds up at the real event volume.
