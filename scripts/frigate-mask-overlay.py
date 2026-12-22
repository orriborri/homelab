#!/usr/bin/env python3
"""Draws the masks Frigate is using on a full daytime frame of the feeder camera, as an SVG.

Red is masked (motion there is ignored); everything else is watched. Uses the live config, so it
shows what Frigate runs, not what Git says. Open the SVG in a browser.

usage: kubectl port-forward svc/frigate 15000:80 -n default &    (see docs/bird-service.md)
       scripts/frigate-mask-overlay.py [out.svg] [event-id]    default: the newest bird event
       FRIGATE_URL overrides http://127.0.0.1:15000
"""
import base64, json, os, sys, urllib.request

url = os.environ.get("FRIGATE_URL", "http://127.0.0.1:15000")
out = sys.argv[1] if len(sys.argv) > 1 else "frigate-masks.svg"
get = lambda path: urllib.request.urlopen(url + path, timeout=60).read()

# /api/feeder/latest.jpg is black at night; a bird event's clean full frame is always from daylight
event = sys.argv[2] if len(sys.argv) > 2 else json.loads(get("/api/events?labels=bird&has_snapshot=1&limit=1"))[0]["id"]
jpg = get(f"/api/events/{event}/snapshot.jpg?crop=0&bbox=0")
cam = json.loads(get("/api/config"))["cameras"]["feeder"]
w, h = cam["detect"]["width"], cam["detect"]["height"]


def polygon(coords):
    # the live config holds relative coordinates (0..1), whatever the YAML was written in
    v = [float(c) for c in coords.split(",")]
    return " ".join(f"{x * w:.0f},{y * h:.0f}" for x, y in zip(v[::2], v[1::2]))


masks = (cam["motion"].get("mask") or {}).items()
shapes = "".join(
    f'<polygon points="{polygon(m["coordinates"])}" fill="red" fill-opacity="0.35" stroke="red" stroke-width="2"><title>{name}</title></polygon>'
    for name, m in masks if m.get("enabled", True)
)
img = base64.b64encode(jpg).decode()
open(out, "w").write(
    f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">'
    f'<image href="data:image/jpeg;base64,{img}" width="{w}" height="{h}" preserveAspectRatio="none"/>{shapes}'
    f'<text x="8" y="24" fill="yellow" font-size="20">event {event}</text></svg>'
)
print(f"{out}: {len(masks)} masks on event {event}")
