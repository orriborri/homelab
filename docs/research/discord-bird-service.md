# Research: how the bird service talks to Discord

Researched 2026-12-12 for issue #656 (parent #625). Decisions it builds on: #655, #658,
`docs/adr/0002-bird-identification-outside-frigate.md`, `GLOSSARY.md` (Bird feeder).

Discord facts are from the official docs source, `discord/discord-api-docs` at commit
`38e22fabbdb2e72ef4274f80db6ab8d6a1fdfd02` (2026-12-11). Paths below `dd:` are files in that
repo (rendered at https://discord.com/developers/docs/...). Crate facts are from crates.io and
the crates' GitHub repositories on the same day.

## Recommendation

- **Gateway bot**, not an HTTP interactions endpoint. No public endpoint, no signature checking.
- **Components V2 message** (`IS_COMPONENTS_V2`), **up to 4 crops per message**; a bundle with more
  crops continues in a second message. Each crop: media gallery (the crop) + text (current answer
  and who gave it) + a select row (24 species) + a button row (`Ei lintu`, `Ei tunnistettava`,
  `Muu laji…`).
- Answer a select or button with **`UPDATE_MESSAGE`** (callback type 7), which edits the message in
  the same response, inside the 3 s deadline. `Muu laji…` answers with a **modal** (Label + Text Input).
- `/tunnistamattomat` is a **guild command**, registered at startup with a bulk overwrite.
- Crate: **twilight 0.18** (`twilight-gateway`, `twilight-http`, `twilight-model`, `twilight-util`).
  Not serenity/poise: their latest release has no Components V2.
- Name list: **BirdLife Suomi's "Suomessa havaitut lintulajit"** Excel file (496 species, with
  scientific, Finnish, Swedish and English names). No reuse licence is stated.

## 1. Gateway vs HTTP interactions endpoint

- Interactions arrive over the gateway by default. An HTTP endpoint is opt-in: you set an
  "Interactions Endpoint URL", which must be a **public** endpoint that answers `PING` and validates
  `X-Signature-Ed25519` / `X-Signature-Timestamp` (dd: `developers/interactions/overview.mdx`, "Configuring an Interactions Endpoint URL").
- Interaction events are not tied to any gateway intent ("Any events *not* listed means it's not
  associated with an intent and will always be sent to your app"; `INTERACTION_CREATE` is not in the
  list; dd: `developers/events/gateway.mdx`, "List of Intents").
- The service must anyway call the REST API outbound to post bundles, so HTTP mode would add a
  public ingress route and Ed25519 verification without removing anything. Its advantage (no
  long-lived connection, scales to zero) does not matter for one always-on pod.
- Gateway send limit is 120 events per 60 s per connection (dd: `developers/events/gateway.mdx`,
  "Rate Limiting"); the bot only sends heartbeats and identify, so this is irrelevant.
- One process, one shard, one replica. Two replicas would both receive every interaction and both
  try to answer it; keep `replicas: 1`.
- Components keep working after a restart: Discord sends the interaction with the message's
  `custom_id`, so put the visit id into the `custom_id` (max 100 chars,
  dd: `developers/components/reference.mdx`) and keep no in-memory state per message.

## 2. Limits that shape the message

### Components

| Limit | Value | Source (dd:) |
|---|---|---|
| Legacy message (no V2 flag) | max 5 action rows, top level | `components/reference.mdx` "Legacy Message Component Behavior" |
| V2 message | max **40 total components**, nested ones count; no top-level limit | `components/reference.mdx` intro; `change-log.mdx` "Raised Component Limits" (2025-04-29) |
| Action row | up to 5 buttons **or** one select | `components/reference.mdx` "Action Row" |
| String select options | max **25**; label/value/description max 100 chars each | `components/reference.mdx` "String Select" |
| Button label | max 80 chars | `components/reference.mdx` "Button" |
| Media gallery | 1–10 items; an item can be `attachment://<filename>` | `components/reference.mdx` "Media Gallery", "Unfurled Media Item" |
| Text display | all text displays in a message together max 4000 chars | `components/reference.mdx` "Text Display" |
| V2 flag | `1 << 15`; once set it cannot be removed; `content`/`embeds` then rejected (400); attachments are not shown unless a component references them | `components/reference.mdx` intro; `resources/message.mdx` "Create Message" |

**Crops per message.** One crop needs: media gallery (1) + text display (1) + action row with a
select (2) + action row with 3 buttons (4) = **8 components**. With one header text display for the
5-minute window: 1 + 8n ≤ 40, so **n ≤ 4**. Wrapping each crop in a Container or adding a Separator
costs one more each and still gives 4. In a legacy message each crop needs two action rows, so only
**2 crops** fit, and the images (plain attachments) cannot sit next to their own menus.

So: V2 message, max 4 crops, split larger bundles into continuation messages. The 24 species plus
one spare fit in one select (25).

### Attachments

- Per-file limit: "The default limit is `20 MiB` for all users", higher with server boosts
  (dd: `developers/reference.mdx` "Uploading Files").
- Max request size when sending a message: **25 MiB** (dd: `developers/resources/message.mdx` "Create Message").
- The docs no longer state a number of files per message. The long-standing limit is 10 (UNVERIFIED);
  4 crops per message stays well below it, and crops are a few hundred kB.
- Upload as `files[n]` in `multipart/form-data`, reference each in its gallery as
  `attachment://<filename>` (dd: `developers/reference.mdx`).

### Editing

- Only the author can edit `content`, `embeds`, `flags` and `components` (dd: `resources/message.mdx` "Edit Message").
  The bot edits only its own messages, so no `MANAGE_MESSAGES` is needed.
- Files sent with an edit are appended. The `attachments` array, when given, must list all
  attachments to keep; leave it out so the crops stay (same section).
- An edit replaces the whole `components` tree: rebuild the full message (all crops) from the JSON
  sidecars each time. Serialize edits per message (one lock per message id) so two people answering
  at once cannot overwrite each other with stale state.

### Interaction responses

- Initial response within **3 seconds**, else the token is invalidated; the token then stays valid
  **15 minutes** for follow-ups and edits (dd: `interactions/receiving-and-responding.mdx`).
- Callback types (same file, "Interaction Callback Type"):
  - `UPDATE_MESSAGE` (7): edit the message the component is on, as the response. Valid for
    component and `MODAL_SUBMIT` interactions. Use it for select, `Ei lintu`, `Ei tunnistettava`,
    and the modal submit.
  - `DEFERRED_UPDATE_MESSAGE` (6): ACK now, edit later. Fallback if writing to the NAS may take longer than ~2 s.
  - `MODAL` (9): show a modal. Not allowed as an answer to a modal submit (no modal chains).
  - `DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE` (5) only accepts the `EPHEMERAL` flag; a V2 message must
    then be set with "Edit Original Interaction Response".
- Interaction endpoints are not bound to the global rate limit (dd: `topics/rate-limits.mdx`).

### Modal (free text, `Muu laji…`)

- Modal: `custom_id` 1–100 chars, title max 45 chars, **1–5 components** (dd: `interactions/receiving-and-responding.mdx` "Modal").
- Use a **Label** (label max 45, description max 100) wrapping a **Text Input**: "Action Row with
  Text Inputs in modals are now deprecated" (dd: `components/reference.mdx`; `change-log.mdx` 2025-08-25 "New Modal Components").
- Text input `min_length`/`max_length` 0–4000; set `max_length` to ~60 for a bird name.
- "Did you mean …?" for a near miss: answer the modal submit with an **ephemeral** message
  (type 4, flag `EPHEMERAL`) holding suggestion buttons; when one is pressed, edit the crop message
  with the normal Edit Message REST call (the bot authored it).

### Rate limits

- Global: 50 requests per second per bot (dd: `topics/rate-limits.mdx` "Global Rate Limit").
- Per-route limits are not documented as numbers; read the `X-RateLimit-*` headers and the
  `X-RateLimit-Bucket` (same file). twilight-http does this for you.
- One bundle per 5 minutes plus one edit per answer is far below any limit.

## 3. Slash command, scopes, permissions, intents

- Register `/tunnistamattomat` as a **guild command**: guild commands "update **instantly**"
  (dd: `interactions/application-commands.mdx` "Making a Guild Command"). Global commands are for
  apps in many servers. Re-registering is an upsert (same name = update). There is a limit of
  200 command creates per day per guild, so register with **Bulk Overwrite**
  (`PUT /applications/{app}/guilds/{guild}/commands`) at startup instead of `POST` each time.
- `default_member_permissions`: leave unset so anyone in the server can use it; restrict which
  channel in Server Settings → Integrations if wanted.
- Answering the command: reply within 3 s with a short `CHANNEL_MESSAGE_WITH_SOURCE`
  ("Lähetetään 4 tunnistamatonta…"), then post the crops as ordinary bundle messages with the bot
  token, so all crop messages look and behave the same.
- **OAuth2 scopes** for the install URL: `bot` + `applications.commands` (`bot` already includes
  `applications.commands`, dd: `interactions/application-commands.mdx` "Registering a Command").
- **Bot permissions** in the bird channel: `VIEW_CHANNEL`, `SEND_MESSAGES` (create message,
  dd: `resources/message.mdx`), `ATTACH_FILES` (crop uploads). `READ_MESSAGE_HISTORY` only if the
  service ever fetches old messages. No `MANAGE_MESSAGES`. Answering interactions needs no channel permission.
- **Intents**: `GUILDS` is enough (or none). `MESSAGE_CONTENT` is **not** needed: the bot never reads
  user messages, interaction payloads carry the chosen values, and "Content in messages that an app
  sends" is exempt anyway (dd: `events/gateway.mdx` "Message Content Intent").
- Secrets: the bot token (and the application id, guild id and channel id, not secret) go into a
  SOPS-encrypted Secret. The public key is only needed for HTTP interactions, so not here.

## 4. Rust crate

| | serenity | poise | twilight |
|---|---|---|---|
| Latest release | 0.12.5, 2025-12-20 | 0.7.1, 2026-10-12 (needs `serenity ^0.12.5`) | 0.18.0, 2026-11-01 |
| Components V2 | **no** in 0.12.5 (`ComponentType` ends at `ChannelSelect = 8`); yes on the unreleased `next` branch | inherits serenity 0.12 | **yes**: Container, Section, MediaGallery, TextDisplay, Label, FileUpload, Checkbox… |
| Modals | yes (legacy ActionRow + InputText) | yes | yes, Label + TextInput |
| Activity | `current` and `next` branches active (commits 2026-11/12); 0.12.5 notes call it "the last release for the 0.12.x series" | releases 2026 | commits 2026-12-12 adding new component fields |
| Runtime | tokio | tokio | tokio; MSRV 1.89, edition 2024 |

Sources: crates.io API for versions; `serenity-rs/serenity` `src/model/application/component.rs` at
`v0.12.5` vs `next`, release notes of `v0.12.5`; `twilight-rs/twilight` at tag `twilight-model-0.18.0`:
`twilight-model/src/channel/message/component/kind.rs`, `.../message/flags.rs`
(`IS_COMPONENTS_V2 = 1 << 15`), `twilight-util/src/builder/message/` (builders for container,
section, label, select menu, text display…), `twilight-http/Cargo.toml` (built-in
`twilight-http-ratelimiting`).

**Pick twilight.** It is the only maintained Rust library with a release that models the V2 message
this design needs. It is a set of small crates (gateway, http, model) rather than a framework,
which suits one command and a few components. poise's value is command parsing, which one
argument-less command does not need. Serenity could send V2 by hand-writing JSON, but incoming
interactions whose message contains V2 components may then fail to deserialize (UNVERIFIED), and
building on an unreleased git branch is worse.

Gotcha: in `twilight-http`'s `CreateMessage`, call `.flags(MessageFlags::IS_COMPONENTS_V2)`
**before** `.components(...)`; the components are validated when set, against the legacy 5-row
limit if the flag is not there yet (`twilight-http/src/request/channel/message/create_message.rs`,
`twilight-validate/src/message.rs` `components(_, is_v2)`).

## 5. Finnish bird names

- **Source**: BirdLife Suomi, "Suomessa havaitut lintulajit":
  https://www.birdlife.fi/lintutieto/suomessa-havaitut-lintulajit/ . Excel download on that page:
  `https://tiedostot.birdlife.fi/lintutieto/lajilista-Suomi-20261113.xls` (302 to a signed
  Google Cloud Storage URL; `curl -L` works). Filename carries the update date; read the current
  link from the page when updating.
- **Content** (checked by converting the file): 496 species (categories A–C, to 31.12.2025),
  rows grouped under order/family header rows; species rows have 6 columns:
  code, scientific name, category, Finnish, Swedish, English, e.g.
  `PARMAJ,Parus major,,talitiainen,talgoxe,Great Tit` and
  `TURMER,Turdus merula,,mustarastas,koltrast,Common Blackbird`.
  Scientific names follow AviList (October 2026 update), Finnish names BirdLife Suomi's name committee.
- **Licence**: none stated; the page shows only "© BirdLife Suomi ry 2026". Treat it as
  reference data: commit a derived CSV (scientific + Finnish name) with attribution, or download at
  build time; ask BirdLife Suomi if redistributing matters.
- **Alternative**: Luomus / FinBIF taxon API, `GET https://api.laji.fi/v0/taxa/MX.37580/species`
  (Aves; `onlyFinnish=true`). It needs a free access token (requests without one return 401
  `AUTHORIZATION_REQUIRED`); its licence was not checked. Use it only if the list has to stay
  current automatically.
- The 24 feeder species in the select menu come from this list too, keyed by scientific name.

## Open points

- Per-message file count limit is no longer in the docs (assumed 10).
- Whether serenity 0.12.5 can deserialize interactions on V2 messages was not tested.
- BirdLife list reuse terms were not confirmed with BirdLife Suomi.
