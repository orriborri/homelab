# Research: does Frigate's bird classifier know Finnish feeder birds?

Researched 2026-12-06 for issue #627. The repo pins `ghcr.io/blakeblackshear/frigate:0.16.0` (`apps/frigate/frigate.yaml`).
Frigate facts come from https://github.com/blakeblackshear/frigate at tags `v0.16.0` and `v0.16.4`. The label facts come from `google-coral/test_data@master`, where `inat_bird_labels.txt` last changed on 2020-11-05.

## Short answer

- **Model:** Google Coral's *MobileNet V2 (iNat birds)*, a quantized TFLite model. It takes 224x224x3 input and was trained on **iNaturalist 2017**. Coral lists it as "900+ birds" and publishes no accuracy figure for it.
- **Species count:** **964 species** plus a `background` class, which makes 965 lines in the label file.
- **Finnish feeder birds:** 16 of the 18 species checked are present. **Willow tit and crested tit are missing.** The coverage is global and North-America heavy (chickadees, American woodpeckers and so on), so near-lookalikes can win: a willow tit may come back as a Coal Tit or as a North American chickadee.
- **Swapping the model:** 0.16 has no config option for this. The only route is to put your own `bird.tflite` and `birdmap.txt` in the model cache. The replacement must match the original's input and output layout. Frigate 0.17+ adds custom object classification, a supported way to train your own MobileNetV2 on `bird` objects with your own classes.

## Which model, and where the labels come from

`frigate/data_processing/real_time/bird.py` (v0.16.0) downloads these two files:

| Cache file | Source |
|---|---|
| `bird.tflite` | `https://raw.githubusercontent.com/google-coral/test_data/master/mobilenet_v2_1.0_224_inat_bird_quant.tflite` |
| `birdmap.txt` | `https://raw.githubusercontent.com/google-coral/test_data/master/inat_bird_labels.txt` |

- The Frigate docs (`docs/docs/configuration/bird_classification.md`) name it "MobileNet INat Bird Classification" and link the same label file.
- The Coral model page (https://coral.ai/models/image-classification/) lists "MobileNet V2 · 900+ birds · iNaturalist 2017 · 224x224x3 · Top-1: N/A".
- Each line of the label file looks like `Scientific name (Common name)`. Frigate keeps only the text inside the parentheses, so the sub_label is the **English common name** in iNaturalist's 2017-era naming. For example, the jackdaw comes out as "Eurasian Jackdaw", not "Western Jackdaw".
- Runtime behaviour (`bird.py`):
  - It runs only on objects labelled `bird`.
  - It crops the box with 10% padding and resizes the crop to 224x224.
  - The output index `964` (`background`) is hardcoded to mean "no bird".
  - A result is set as the sub_label only when the score is at least `classification.bird.threshold`. The default is `0.9` (`frigate/config/classification.py`).

## Species check

Line numbers refer to `inat_bird_labels.txt`. The label is the text Frigate will show.

| Bird | Scientific name | Present? | Label (line) |
|---|---|---|---|
| Great tit | *Parus major* | yes | Great Tit (696) |
| Blue tit | *Cyanistes caeruleus* | yes | Eurasian Blue Tit (666) |
| House sparrow | *Passer domesticus* | yes | House Sparrow (672) |
| Eurasian tree sparrow | *Passer montanus* | yes | Eurasian Tree Sparrow (671) |
| Common chaffinch | *Fringilla coelebs* | yes | Common Chaffinch (193) |
| European greenfinch | *Chloris chloris* | yes | European Greenfinch (738) |
| Eurasian bullfinch | *Pyrrhula pyrrhula* | yes | Eurasian Bullfinch (129) |
| Yellowhammer | *Emberiza citrinella* | yes | Yellowhammer (94) |
| Great spotted woodpecker | *Dendrocopos major* | yes | Great Spotted Woodpecker (432) |
| Eurasian nuthatch | *Sitta europaea* | yes | Eurasian Nuthatch (779) |
| Eurasian magpie | *Pica pica* | yes | Eurasian Magpie (545) |
| Western jackdaw | *Corvus (Coloeus) monedula* | yes | Eurasian Jackdaw (952) |
| Coal tit | *Periparus ater* | yes | Coal Tit (663) |
| Willow tit | *Poecile montanus* | **no** | none (only American *Poecile* chickadees, lines 659-662) |
| Crested tit | *Lophophanes cristatus* | **no** | none |
| Brambling | *Fringilla montifringilla* | yes | Brambling (192) |
| Eurasian siskin | *Spinus spinus* | yes | Eurasian Siskin (652) |
| Common redpoll | *Acanthis flammea* | yes | Common Redpoll (726); there is no separate Arctic redpoll |

Other Finnish garden birds that are present: Long-tailed Tit (881), Hawfinch (159), Fieldfare (273), Eurasian Blackbird (482), Bohemian Waxwing (896), Eurasian Jay (960), Hooded Crow (301), Common Wood-Pigeon (311), Red and White-winged Crossbill (242, 244), European Robin (557) and Eurasian Collared-Dove (303).

Missing: marsh tit, and lesser spotted woodpecker (no *Dendrocopos/Dryobates minor*).

Grep commands used, run against the label file:
`grep -n '^Parus major' inat_bird_labels.txt` and so on for each scientific name, with the older synonyms checked as well (`Carduelis chloris/spinus/flammea`, `Coloeus monedula`).

## Can it be swapped for a Europe-specific model?

**In 0.16 (what the repo runs), only by replacing the cached files:**

- `bird.py` downloads the files only if `/config/model_cache/bird/bird.tflite` and `/config/model_cache/bird/birdmap.txt` are missing (`MODEL_CACHE_DIR = /config/model_cache` in `frigate/const.py`). If you place your own files there, Frigate uses them.
- No config key sets the model path, the labels or a species allow-list.
- The `GITHUB_RAW_ENDPOINT` env var, which is in v0.16.4 but not in v0.16.0, only changes the download host. The path stays `google-coral/test_data/master/...`, so it works as a mirror, not as a way to pick a different model.

A replacement model must keep these hardcoded assumptions:

- It is a TFLite model whose input takes raw uint8 RGB at 224x224x3, with no normalization step in Frigate.
- It has one output tensor of class scores. Frigate normalises it as `res / res.sum()`.
- Output index **964** means "no bird". A model with fewer classes never hits the "no bird" case. A model with more classes has whatever species sits at index 964 silently dropped.
- Labels are read in order, one per line. Frigate keeps the text between `(` and `)`. A line with no parentheses comes through whole, except its last character, which is normally the newline. So the file needs a trailing newline.

Editing `birdmap.txt` alone can rename labels, for example to Finnish names in the same `Scientific (Name)` format. It cannot remove species, because the model still scores all 964.

**In 0.17+, the supported route is custom object classification:**

- See `docs/docs/configuration/custom_classification/object_classification.md` at `v0.17.0`.
- You configure `classification.custom.<name>.object_config.objects: [bird]` and train a MobileNetV2 inside Frigate on your own feeder snapshots, one class per species plus `none`.
- A sub_label is assigned only after at least 3 attempts, 60% of which agree, each at or above the threshold (default 0.8).
- If you use it, turn off `classification.bird`. Both write `sub_label`, and an object can have only one.
- This needs an upgrade from 0.16.0, and the version releases since then: 0.17.x, 0.18.x, latest v0.18.3 on 2026-11-19.

## Not verified

- I did not test the model's accuracy on real feeder images. Coral publishes no top-1 figure for it.
- I did not look for a ready-made Europe-specific TFLite model with the same layout. None was checked.
- Whether the cluster's Frigate has actually downloaded these files was not checked.
