#!/usr/bin/env python3
"""launchers-config.py <config home> <launchers json> : pixels scenario, step 2.R2.
Adds the owner's launchers (the repo fixture rust/sky-panel/tests/fixtures/launchers-owner.json: 7 desktop ids, plus one without a desktop file) as `launcher` items to the
bench profile's private panel.json (before the `power` item; the live panel.json of the owner has none: his launchers live in the dock)
and gives the bench profile the owner's icon theme (kdeglobals [Icons] Theme=Sky-Dark-Icons, which inherits Papirus-Dark): without a
kdeglobals the private plasmashell would pick the stock default and the lookup under test would not be the owner's.
Both panels (the original plasmoids and the Rust panel) read these two private files."""
import json
import os
import sys

config_home, fixture = sys.argv[1:3]
path = os.path.join(config_home, "sky-desktop", "panel.json")
panel = json.load(open(path))
apps = [e.split(":", 1)[1].removesuffix(".desktop") for e in json.load(open(fixture))]
# an eighth launcher whose desktop file does not exist: its icon is the `application-x-executable` fallback (`Icon=` empty)
apps.append("r2-no-such-app")
items = [i for i in panel["items"] if i.get("kind") != "launcher"]
at = next(n for n, i in enumerate(items) if i["kind"] == "power")
new = [{"kind": "launcher", "id": f"l{n + 1}", "app": app, "gap": 12, "scale": 1.0, "visible": True, "color": None, "font": None} for n, app in enumerate(apps)]
panel["items"] = items[:at] + new + items[at:]
with open(path, "w") as f:
    json.dump(panel, f)
with open(os.path.join(config_home, "kdeglobals"), "w") as f:
    f.write("[Icons]\nTheme=Sky-Dark-Icons\n")
print(f"launchers-config: {len(new)} launcher items, icon theme Sky-Dark-Icons")
