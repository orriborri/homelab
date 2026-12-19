#!/usr/bin/env python3
"""Writes a sample data directory (visits and crops) the bird service can run on without the NAS.
usage: make-demo-data.py <dir>
Answered visits for the 29 days before today make the species ordering interesting; today has
three answered visits and three waiting ones: a strong model guess, a weak one, and none."""
import base64, json, random, sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from zoneinfo import ZoneInfo

CROP = base64.b64decode("/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA4KCw0LCQ4NDA0QDw4RFiQXFhQUFiwgIRokNC43NjMuMjI6QVNGOj1OPjIySGJJTlZYXV5dOEVmbWVabFNbXVn/2wBDAQ8QEBYTFioXFypZOzI7WVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVlZWVn/wAARCAEsASwDASIAAhEBAxEB/8QAFwABAQEBAAAAAAAAAAAAAAAAAAIBBf/EABUQAQEAAAAAAAAAAAAAAAAAAAAR/8QAFwEBAQEBAAAAAAAAAAAAAAAAAAEDBP/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AOqJpXOzUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQYMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMATSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAbSsAZSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAVSpAZSppVFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUGUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUGUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUFUqaUGCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUFCaUGDKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUEjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUEjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGjKUGUqRRVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBVKkBgwBowBowBowBowBowBowBowBowBowBowBowBowBowBowBowBowBowBowBNKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBtKwBNKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBtKylBlKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBlKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBVKmlBgmlUUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQUJpQYMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAaMAf/2Q==")  # a flat 300x300 placeholder
SPECIES = {"talitiainen": ("Parus major", 45), "mustarastas": ("Turdus merula", 30), "viherpeippo": ("Chloris chloris", 20),
           "sinitiainen": ("Cyanistes caeruleus", 10), "punatulkku": ("Pyrrhula pyrrhula", 5), "käpytikka": ("Dendrocopos major", 3)}
HEL = ZoneInfo("Europe/Helsinki")
rng = random.Random(7)
out = Path(sys.argv[1])

def write(vid, arrival, identification=None, guesses=None):
    visit = {"id": vid, "camera": "feeder", "arrival": arrival.isoformat().replace("+00:00", "Z"),
             "departure": (arrival + timedelta(seconds=rng.randint(2, 30))).isoformat().replace("+00:00", "Z"),
             "score": 0.9, "box": [0.2, 0.2, 0.7, 0.7], "identification": identification, "history": [],
             "suggestion": {"model": "demo", "at": arrival.isoformat().replace("+00:00", "Z"), "guesses": guesses} if guesses else None}
    local = arrival.astimezone(HEL)
    stem = out / local.strftime("%Y-%m-%d") / f"{local.strftime('%H%M%S')}_{vid}"
    stem.parent.mkdir(parents=True, exist_ok=True)
    Path(f"{stem}.json").write_text(json.dumps(visit, indent=1))
    Path(f"{stem}.jpg").write_bytes(CROP)

def species(name):
    return {"answer": {"kind": "species", "finnish": name, "scientific": SPECIES[name][0]}, "at": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")}

now = datetime.now(timezone.utc)
today = now.astimezone(HEL).replace(hour=0, minute=0, second=0, microsecond=0).astimezone(timezone.utc)
names, weights = zip(*[(n, w) for n, (_, w) in SPECIES.items()])
n = 0
for day in range(1, 30):
    for _ in range(rng.randint(2, 7)):
        n += 1
        t = today - timedelta(days=day) + timedelta(hours=rng.randint(8, 16), minutes=rng.randint(0, 59), seconds=rng.randint(0, 59))
        roll = rng.random()
        ident = ({"answer": {"kind": "not_a_bird"}, "at": t.isoformat().replace("+00:00", "Z")} if roll < 0.03 else
                 {"answer": {"kind": "unidentifiable"}, "at": t.isoformat().replace("+00:00", "Z")} if roll < 0.06 else
                 species(rng.choices(names, weights)[0]))
        write(f"17000{n:05d}.{n:06d}-demo{n:03d}", t, ident)
guess = lambda f, p: {"finnish": f, "scientific": SPECIES.get(f, ("", 0))[0], "p": p}
for i, (name, g) in enumerate([("talitiainen", [guess("talitiainen", 0.82), guess("sinitiainen", 0.1), guess("hömötiainen", 0.03)]),
                               (None, [guess("ei lintu", 0.06), guess("harakka", 0.01), guess("hippiäinen", 0.01)]),
                               (None, None)]):
    t = today + timedelta(hours=8 + i, minutes=10 * i)
    write(f"17999{i:05d}.{i:06d}-wait{i}", t, None, g)            # waiting: strong, weak, no guess
    write(f"17998{i:05d}.{i:06d}-done{i}", t - timedelta(minutes=5), species(["mustarastas", "viherpeippo", "talitiainen"][i]))
print(f"wrote {sum(1 for _ in out.rglob('*.json'))} visits to {out}")
