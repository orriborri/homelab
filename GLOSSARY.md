# Homelab

Terms for the domains hosted in the homelab: the personal knowledge system and the bird feeder.

## Language

### Second brain

**Second brain**:
The durable collection of personal knowledge, retained source evidence and its
organizational registry.

**Vault**:
The canonical collection of readable JDex notes and documents within the second brain.

**Evidence**:
Retained original source material that supports a factual claim, including its
identity and source version.

**Proposal**:
A generated note or update awaiting validation and reviewed publication into the vault.

**JDex registry**:
The existing mapping of exact JDex IDs to category names and canonical locations.
Category membership and publication permission are separate decisions.

### Bird feeder

**Detection**:
Something the camera reported as a bird at the feeder. It becomes a visit unless it is rejected.
_Avoid_: Event, sighting, alert

**Visit**:
One bird present at the feeder, from arrival until it leaves. Simultaneous birds are separate visits; a returning bird starts a new visit.
_Avoid_: Event, sighting

**Rejected detection**:
A detection that turned out not to be a bird, such as snow, a leaf or a squirrel. It is kept but never counted as a visit.
_Avoid_: False visit, false positive

**Crop**:
The picture of the bird in one detection, cut out of the camera frame.
_Avoid_: Snapshot, thumbnail, image

**Identification**:
The answer given about a detection: a species, unidentifiable, or not a bird, together with when it was given. The latest answer wins.
_Avoid_: Classification, label, sub-label

**Suggestion**:
A model's guesses about the species in a crop, each with how sure the model is. It is not an identification until someone accepts it.
_Avoid_: Prediction, classification, auto-label

**Unknown visit**:
A visit that nobody has identified yet. It still counts as a visit.
_Avoid_: Unclassified bird, miss

**Unidentifiable visit**:
A visit whose bird was looked at but whose species cannot be told. It counts as a visit and waits for no one.
_Avoid_: Unknown species, unclear

**Manual identification**:
An identification made by a person.
_Avoid_: Correction, relabel
