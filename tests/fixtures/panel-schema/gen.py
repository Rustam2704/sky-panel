#!/usr/bin/env python3
"""Generates the shared `panel.json` schema fixtures (step 4.3) by running the Python schema owner.

One file per case, `<name>.json`:
  panel_json   the exact text of ~/.config/sky-desktop/panel.json (null = no file)
  writes       optional: `sky-panel-set` calls applied in order on top of panel_json (each a list of arguments)
  compact      json.dumps(panel_settings.load(<file after the writes>), separators=(",", ":")): the effective result, as text
  expected     the same as a JSON object (for reading)
  look_of      {kind_or_id: panel_settings.look(...) as compact text} for the kinds listed in the case

Both `tests/test_spectre_panel_json.py` (Python schema owner) and `rust/sky-panel/tests/panel_schema_fixtures.rs` (the
Rust loader `settings::load_text` and `cli::run_set`) must reproduce `compact` and `look_of` exactly. Run:
    python3 rust/sky-panel/tests/fixtures/panel-schema/gen.py
With a directory argument it writes there instead (tests/test_spectre_panel_json.py regenerates into a temp dir and
compares byte for byte, so the files cannot drift from the original). It rewrites the files; `git diff` then shows what the original's behaviour is, nothing is hand-edited.
Cases avoid fc-match (a font given as a family name depends on the machine); dict fonts point at files that do not exist.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
sys.path.insert(0, str(ROOT / "desktop/share/sky-desktop"))
import panel_settings  # noqa: E402

SEED = (ROOT / "desktop-hosts/spectre/config/sky-desktop/panel.json.seed").read_text()
SET = ROOT / "desktop/bin/sky-panel-set"


def item(kind, **kw):
    return {"kind": kind, **kw}


LIVE_LIKE = {  # the owner's live shape: no gpu, cpu/memory before wifi/ping, workspace gap 13
    "items": [item(k) for k in ["apple", "kickoff", "spacer", "dock", "workspace", "telegram", "cpu", "memory", "wifi", "ping", "weather",
                                "battery", "audio", "layout", "date", "clock", "power"]],
    "look": {"text_scale": 1.0},
}
LIVE_LIKE["items"][1]["fixed"] = True
LIVE_LIKE["items"][2]["fixed"] = True

CASES = {
    "missing-file": dict(panel=None, look=["wifi", "cpu"]),
    "empty-file": dict(panel=""),
    "corrupt-json": dict(panel="{not json"),
    "root-is-list": dict(panel="[1, 2]"),
    "root-is-string": dict(panel='"x"'),
    "empty-object": dict(panel="{}", look=["clock"]),
    "repo-seed": dict(panel=SEED, look=["workspace", "wifi", "power"]),
    "live-shape-gpu-missing": dict(panel=json.dumps(LIVE_LIKE), look=["gpu", "cpu"]),
    "hidden-fixed-item-forced-visible": dict(panel=json.dumps({"items": [item("kickoff", visible=False), item("spacer", visible=0)]})),
    "builtin-duplicates-dropped": dict(panel=json.dumps({"items": [item("wifi", gap=3), item("wifi", gap=9), item("cpu")]})),
    "own-items-ids": dict(panel=json.dumps({"items": [
        item("command", id="c1", exec="  echo a ", period=5, click=7, gap=4.5, scale=2.0, visible=0),
        item("command", id="c1", exec="dup"), item("command", exec="no id"), item("command", id="c2", exec="  "),
        item("command", id="c3", exec=5), item("launcher", id="l1", app=" a.desktop "), item("launcher", id="l2"),
        item("launcher", id=7, app="n"), item("gap", id="g1", width="30"), item("gap", id="g2", width=-4), item("gap"),
        item("mystery", id="m1")]}), look=["c1", "l1", "g1", "nothing"]),
    "clamps": dict(panel=json.dumps({"items": [item("wifi", gap=999, scale=9), item("ping", gap=-50, scale=0.1), item("cpu", gap=200.4, scale=1.23456789),
                                               item("command", id="c1", exec="x", period=1, gap=12), item("command", id="c2", exec="x", period=10 ** 12),
                                               item("gap", id="g1", width=0), item("gap", id="g2", width=999)],
                                    "look": {"text_scale": 0.1, "gap_scale": 9}}), look=["wifi", "ping", "c1"]),
    "half-even-and-strings": dict(panel=json.dumps({"items": [item("wifi", gap=0.5), item("ping", gap=1.5), item("cpu", gap=2.5), item("memory", gap="7"),
                                                              item("gpu", gap="1e1"), item("weather", scale="1.2"), item("battery", tray="50"),
                                                              item("audio", tray=3.9), item("date", visible=""), item("clock", visible="no")]}),
                                  look=["wifi", "memory", "battery"]),
    "nan-infinity-in-text": dict(panel='{"items": [{"kind": "wifi", "gap": NaN, "scale": Infinity}, {"kind": "ping", "gap": -Infinity, "scale": NaN}], '
                                       '"look": {"text_scale": NaN, "gap_scale": -Infinity}}', look=["wifi", "ping"]),
    "colours": dict(panel=json.dumps({"items": [item("wifi", color="#ABCDEF"), item("ping", color="red"), item("cpu", color=123), item("memory", color="#12345"),
                                                item("gpu", color="#abcdef\n")],
                                      "look": {"accent": "#FFAA00", "light": "bad", "muted": 5, "text": "#00ff00"}}), look=["wifi", "cpu", "gpu"]),
    "fonts-as-dicts": dict(panel=json.dumps({"items": [item("wifi", font={"family": "X", "file": "/nonexistent/x.ttf"}), item("ping", font={"family": "", "file": "/a.ttf"}),
                                                       item("cpu", font=5), item("memory", font={"family": "Y", "file": "relative.ttf"})],
                                             "look": {"font": {"family": "Z", "file": "/nonexistent/z.otf"}}}), look=["wifi", "cpu"]),
    "unknown-keys-and-bad-containers": dict(panel=json.dumps({"extra": 1, "items": [item("wifi", junk=True, gap=3), 5, "x", None, [1]], "look": {"nope": 1}})),
    "items-not-a-list": dict(panel=json.dumps({"items": {"kind": "wifi"}, "look": [1]})),
    "look-not-a-dict": dict(panel=json.dumps({"items": [item("wifi")], "look": "x"})),
    "missing-builtins-inserted-in-place": dict(panel=json.dumps({"items": [item("clock", gap=1)]})),
    "missing-builtins-around-own-items": dict(panel=json.dumps({"items": [item("command", id="c1", exec="x"), item("power"), item("gap", id="g1")]})),
    "unhashable-kind-gives-defaults": dict(panel=json.dumps({"items": [{"kind": ["wifi"]}]})),
    "big-numbers": dict(panel='{"items": [{"kind": "wifi", "gap": 99999999999999999999999}, {"kind": "ping", "scale": 1e400}], "look": {"text_scale": 1e-9}}'),
    "unicode-ids": dict(panel=json.dumps({"items": [item("command", id="é ü", exec="x"), item("launcher", id="l 1", app="a")], "look": {}}, ensure_ascii=False),
                        look=["é ü", "l 1"]),
    "duplicate-keys-last-wins": dict(panel='{"items": [{"kind": "wifi", "gap": 1, "gap": 8}], "items": [{"kind": "ping", "gap": 2, "kind": "cpu"}]}'),
    "bom-is-corrupt": dict(panel='﻿{"items": []}'),
    # --- writes: the same files after `sky-panel-set` calls, loaded
    "write-set-and-move": dict(panel=None, writes=[["set", "seq=5", "item.wifi.gap=5.5", "look.text_scale=1.2", "item.cpu.visible=false", "item.ping.color=#ABCDEF"],
                                                    ["move", "seq=6", "from=4", "to=7"]], look=["wifi", "cpu", "ping"]),
    "write-add-remove": dict(panel=None, writes=[["add", "seq=1", "kind=command", "exec= echo a ", "period=250", "click=go"], ["add", "seq=2", "kind=launcher", "app=x.desktop"],
                                                  ["add", "seq=3", "kind=gap", "width=0"], ["remove", "seq=4", "id=wifi"], ["remove", "seq=5", "id=c1"]], look=["c1", "l1", "g1"]),
    "write-stale-seq-dropped": dict(panel=None, writes=[["set", "seq=10", "item.wifi.gap=1"], ["set", "seq=9", "item.wifi.gap=2"], ["set", "item.wifi.gap=4"]]),
    "write-reset-restore": dict(panel=json.dumps(LIVE_LIKE), writes=[["set", "seq=1", "item.cpu.gap=3"], ["reset", "seq=2"],
                                                                      ["restore", "seq=3", "state=eyJpdGVtcyI6IFt7ImtpbmQiOiAid2lmaSIsICJnYXAiOiA3fV0sICJsb29rIjogeyJ0ZXh0X3NjYWxlIjogMS4xfX0="]]),
    "write-adopt-order": dict(panel=json.dumps(LIVE_LIKE), writes=[["adopt-order", "ids=clock,date,power,wifi,cpu"]]),
    "write-rejected-leaves-file": dict(panel=json.dumps(LIVE_LIKE), writes=[["set", "seq=1", "item.kickoff.visible=false"], ["set", "seq=2", "item.wifi.gap=x"], ["frob"]]),
}


def run_writes(panel, writes):
    """Apply the calls with the Python CLI in a private config dir; returns (panel.json text or None)."""
    with tempfile.TemporaryDirectory() as td:
        cfg = Path(td) / "config/sky-desktop"
        cfg.mkdir(parents=True)
        if panel is not None:
            (cfg / "panel.json").write_text(panel)
        env = {**os.environ, "XDG_CONFIG_HOME": str(Path(td) / "config"), "HOME": td, "PYTHONDONTWRITEBYTECODE": "1"}
        for call in writes:
            subprocess.run([sys.executable, str(SET), *call], env=env, capture_output=True, check=False)
        f = cfg / "panel.json"
        return f.read_text() if f.exists() else None


def effective(panel_text):
    with tempfile.TemporaryDirectory() as td:
        path = Path(td) / "panel.json"
        if panel_text is not None:
            path.write_text(panel_text)
        return panel_settings.load(path)


def main(out_dir=None):
    out_dir = Path(out_dir) if out_dir else HERE
    out_dir.mkdir(parents=True, exist_ok=True)
    for old in out_dir.glob("*.json"):
        old.unlink()
    for name, spec in CASES.items():
        panel, writes = spec["panel"], spec.get("writes")
        final = run_writes(panel, writes) if writes else panel
        cfg = effective(final)
        out = {"name": name, "panel_json": panel}
        if writes:
            out["writes"] = writes
        out["compact"] = json.dumps(cfg, separators=(",", ":"))
        out["expected"] = cfg
        if spec.get("look"):
            out["look_of"] = {k: json.dumps(panel_settings.look(k, cfg), separators=(",", ":")) for k in spec["look"]}
        (out_dir / f"{name}.json").write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{len(CASES)} fixtures written to {out_dir}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else None)
