#!/usr/bin/env python3
"""Per day: bird events Frigate detected and how big the birds look in the frame.

A drop in the median box size with the count falling the same day means the camera view changed
(the phone zoomed out or moved), not that the birds left: the motion filter in
apps/frigate/frigate.yaml (contour_area) is tuned for one framing, and small birds fall under it
when the view widens. Fix the framing; lowering the threshold gives tiny, hard to identify crops.

usage: kubectl port-forward svc/frigate 15000:80 -n default &    (see docs/bird-service.md)
       scripts/bird-framing.py [days=14]       FRIGATE_URL overrides http://127.0.0.1:15000
"""
import datetime, json, os, statistics, sys, urllib.request

url = os.environ.get("FRIGATE_URL", "http://127.0.0.1:15000")
days = int(sys.argv[1]) if len(sys.argv) > 1 else 14
since = (datetime.datetime.now() - datetime.timedelta(days=days)).timestamp()
events = json.load(urllib.request.urlopen(f"{url}/api/events?labels=bird&limit=5000&after={since}", timeout=60))
per_day = {}
for e in events:
    box = (e.get("data") or {}).get("box") or []
    if len(box) == 4:
        day = datetime.datetime.fromtimestamp(e["start_time"]).strftime("%Y-%m-%d")
        per_day.setdefault(day, []).append(box[2] * box[3] * 100)
print(f"{'day':10} {'events':>6} {'median box':>11} {'smallest':>9}   (box area as % of the frame)")
for day in sorted(per_day):
    a = per_day[day]
    print(f"{day:10} {len(a):>6} {statistics.median(a):>10.2f}% {min(a):>8.2f}%")
