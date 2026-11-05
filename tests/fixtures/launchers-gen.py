#!/usr/bin/env python3
"""Generates launchers-python.json (step 3.6): the bytes the ORIGINAL writer puts into launchers.json for given lists.

Cases that can travel through an appletsrc line (no newline/control character, no comma) are written by running
`sync_shared_launchers` of desktop-hosts/spectre/bin/sky-genmond itself (seed path: the file is absent). The other cases run the two
statements of genmond:1026-1028 (`json.dump(shared, out, separators=(",", ":"))`, `out.write("\\n")`) on the list directly.
Run: python3 launchers-gen.py > launchers-python.json   (needs PyGObject only because the genmond module imports gi)
"""
import importlib.machinery, importlib.util, io, json, os, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
GENMOND = os.path.join(HERE, "../../../../desktop-hosts/spectre/bin/sky-genmond")


def load():
    loader = importlib.machinery.SourceFileLoader("sky_genmond", GENMOND)
    spec = importlib.util.spec_from_loader("sky_genmond", loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def via_genmond(g, lst):
    with tempfile.TemporaryDirectory() as tmp:
        rc = os.path.join(tmp, "appletsrc")
        shared = os.path.join(tmp, "sky-desktop", "launchers.json")
        with open(rc, "w", encoding="utf-8") as f:
            f.write("[Containments][1]\nplugin=org.kde.panel\nskyRole=main\n"
                    "[Containments][1][General]\nAppletOrder=2;\n"
                    "[Containments][1][Applets][2]\nplugin=org.sky.panel.dock\n"
                    "[Containments][1][Applets][2][Configuration][General]\nlaunchers=" + ",".join(lst) + "\n")
        g.sync_shared_launchers(rc, shared, lambda: None, {}, {})
        with open(shared, "rb") as f:
            return f.read().decode("utf-8")


def direct(lst):
    out = io.StringIO()
    json.dump(lst, out, separators=(",", ":"))
    out.write("\n")
    return out.getvalue()


def main():
    g = load()
    with open(os.path.join(HERE, "launchers-owner-live.json"), encoding="utf-8") as f:
        owner = json.load(f)
    uuid_a, uuid_b = "11111111-2222-3333-4444-555555555555", "66666666-7777-8888-9999-aaaaaaaaaaaa"
    appletsrc_cases = [
        ("owner", owner),
        ("empty", []),
        ("single", ["applications:kitty.desktop"]),
        ("non-ascii", ["applications:Привіт.desktop", "applications:日本語.desktop", "applications:é.desktop"]),
        ("quote-backslash", ['applications:a"b.desktop', "applications:c\\d.desktop"]),
        ("url-chars", ["file:///usr/share/applications/a b.desktop", "preferred://browser", "applications:x&y<z>'q'.desktop"]),
    ]
    direct_cases = [
        ("activity-prefix-newline", [f"[{uuid_a},{uuid_b}]\napplications:a.desktop", "applications:b.desktop"]),
        ("astral", ["applications:\U0001F600.desktop"]),
        ("controls", ["a\tb", "a\rb", "a\x08b", "a\x0cb", "a\x00b", "a\x1fb", "a\x7fb"]),
        ("duplicates-kept", ["applications:a.desktop", "applications:a.desktop"]),
    ]
    cases = []
    for name, lst in appletsrc_cases:
        cases.append({"name": name, "via": "sky-genmond sync_shared_launchers (seed path)", "list": lst, "file": via_genmond(g, lst)})
    for name, lst in direct_cases:
        cases.append({"name": name, "via": "genmond:1026-1028 statements (json.dump + newline)", "list": lst, "file": direct(lst)})
    json.dump({"generator": "tests/fixtures/launchers-gen.py", "python": sys.version.split()[0], "cases": cases}, sys.stdout, ensure_ascii=True, indent=1)
    sys.stdout.write("\n")


main()
