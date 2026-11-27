#!/usr/bin/env bash
# render-qtsvg.sh - plan step 0.6 of work/2026-11-04-panel-rust: the PICTURE ORACLE.
#
# Every picture the panel shows is loaded by the Plasma indicator through QtSvg (SVG) or Qt's PNG reader, so the
# original is "what Qt draws", not resvg. This script renders every picture the originals produced for the scripted
# inputs of step 0.7 (rust/sky-panel/tests/fixtures: inline SVG texts + PNG files) with the SAME Qt Quick Image
# properties the indicator uses (indicator main.qml:540-586, PanelScale.qml):
#     width  = round(naturalWidth * itemScale) / 1.4      (reference px -> logical px, itemScale 1)
#     sourceSize = max(1, round(logical * outputDpr))      fillMode Stretch, cache false, smooth false (weather: true)
#     naturalWidth/Height = ceil(svg width/height) (sky-genmond picture_size) or the PNG IHDR; layout badges (no <size>
#     tag) are measured by an invisible Image like `artMeasure`.
# once per output scale: DPR 1.0 and DPR 1.4 (QT_SCALE_FACTOR gives the window devicePixelRatio the panel reads from
# Window.window.devicePixelRatio). Output: pictures/dpr<N>/<item>/<state-slug>-<hash>.png + pictures/manifest.json.
#
# Safety: QT_QPA_PLATFORM=offscreen, software scene graph, a dead session bus (DBUS_SESSION_BUS_ADDRESS=unix:path=
# /nonexistent), private HOME/XDG_* dirs. plasmashell / kwin are never started; only qml6 (a plain Qt runtime).
#
# Usage:  render-qtsvg.sh [--out DIR]       render into DIR (default work/2026-11-04-panel-rust/oracle/pictures)
#         render-qtsvg.sh --check           render into a scratch dir and compare with the committed pictures (exit 1 on drift)
#         render-qtsvg.sh --determinism     render twice into scratch dirs and `cmp` every file (exit 1 on a difference)
#         render-qtsvg.sh --calibrate       (re)write thresholds.json from the pictures in --out (see its "method")
# Needs: qml6 (Qt 6.12 + QtQuick + Kirigami), python3 with PIL (finalize/calibrate only), rsvg-convert (calibrate only).
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../../../setup" && pwd)
WORK=$ROOT/work/2026-11-04-panel-rust
OUT=$WORK/oracle/pictures
MODE=render
while [ $# -gt 0 ]; do
    case $1 in
        --out) OUT=$(realpath -m "$2"); shift 2 ;;
        --check) MODE=check; shift ;;
        --determinism) MODE=determinism; shift ;;
        --calibrate) MODE=calibrate; shift ;;
        -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

SCRATCH=${TMPDIR:-/tmp}
if [ -n "${CLAUDE_SCRATCH:-}" ]; then SCRATCH=$CLAUDE_SCRATCH; fi
BOX=$(mktemp -d "$SCRATCH/render-qtsvg.XXXXXX")
if [ -z "${ORACLE_KEEP_BOX:-}" ]; then trap 'rm -rf "$BOX"' EXIT; else echo "box kept: $BOX" >&2; fi

# ---------------------------------------------------------------- the QML renderer (what the indicator does)
write_qml() {
cat > "$BOX/render.qml" <<'QML'
import QtQuick
import QtQuick.Window
import org.kde.kirigami as Kirigami

// One window, one Loader. Each job is one picture: created exactly as the indicator creates it, then grabToImage()d
// at the window's device pixel ratio (the window DPR comes from QT_SCALE_FACTOR, like the panel's output scale).
Window {
    id: win
    visible: true
    width: 520
    height: 140
    color: "transparent"
    readonly property real reference: 1.4          // PanelScale.referencePxPerLogicalPx
    property var jobs: []
    property int index: -1
    property var job: null
    property real measuredW: 0
    property real measuredH: 0
    property int waited: 0
    function device(logicalPx) { return Math.max(1, Math.round(logicalPx * win.devicePixelRatio)) }   // PanelScale.device

    Image { id: measure; visible: false; cache: false }     // the indicator's `artMeasure`

    Loader { id: loader; x: 0; y: 0 }

    Component {
        id: artC          // compact.art / apple / power: Image, Stretch, sourceSize by the raster rule
        Item {
            width: win.job.w / win.reference
            height: win.job.h / win.reference
            property alias pic: pic
            Image {
                id: pic
                opacity: win.job.opacity === undefined ? 1 : win.job.opacity     // on the Image: grabToImage ignores the root item's own opacity
                width: parent.width
                height: parent.height
                source: win.job.src
                sourceSize.width: win.device(width)
                sourceSize.height: win.device(height)
                fillMode: Image.Stretch
                smooth: win.job.smooth
                cache: false
            }
        }
    }
    Component {
        id: iconC         // launcher: Kirigami.Icon px(40)/1.4 square
        Item {
            width: win.job.w / win.reference
            height: win.job.h / win.reference
            property alias pic: icon
            Kirigami.Icon { id: icon; anchors.centerIn: parent; width: parent.height; height: width; source: win.job.src }
        }
    }
    Component {
        id: dockC         // dock slot icon: iconSize 44 logical, scale 1.16, launcher 0.8, per-slot 0.62 / 1
        Item {
            width: 52
            height: 52
            property alias pic: icon
            Kirigami.Icon { id: icon; anchors.centerIn: parent; scale: 1.16; width: 44; height: 44; source: win.job.src; opacity: win.job.iconOpacity * win.job.opacity }
        }
    }
    Component {
        id: textC         // the indicator's fallback Text (kind != workspace): Diablo 18 pt rich text
        Item {
            width: Math.ceil(t.implicitWidth) + 2
            height: Math.ceil(t.implicitHeight) + 2
            property alias pic: t
            Text { id: t; x: 1; y: 1; textFormat: Text.RichText; text: win.job.text; color: win.job.color; font.family: win.job.family; font.pointSize: win.job.pointSize }
        }
    }
    Component {
        id: stripC        // the workspace strip: 6 cells [82,82,82,82,82,62] reference px, digit centred at px(32)
        Item {
            id: strip
            width: (82 * 5 + 62) / win.reference
            height: 39
            Row {
                spacing: 0
                Repeater {
                    model: 6
                    Item {
                        width: [82, 82, 82, 82, 82, 62][index] / win.reference
                        height: strip.height
                        opacity: win.job.opacity
                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            x: 32 / win.reference - implicitWidth / 2
                            text: String(index + 1)
                            font.family: "Diablo"
                            font.pointSize: 18 * 1.25
                            font.features: ({"tnum": 1})
                            font.bold: win.job.bold
                            color: win.job.color
                        }
                    }
                }
            }
        }
    }

    function begin() {
        index++
        if (index >= jobs.length) { console.warn("DONE " + jobs.length); Qt.quit(); return }
        loader.sourceComponent = null        // no stale item: a measured job fills job.w/h AFTER the binding saw the job
        job = jobs[index]
        waited = 0
        measuredW = 0
        measuredH = 0
        if (job.measure) {
            measure.source = job.src
            poll.start()
        } else {
            create()
        }
    }
    function create() {
        const c = { art: artC, icon: iconC, dock: dockC, text: textC, strip: stripC }[job.type]
        loader.sourceComponent = c
        poll.start()
    }
    function ready() {
        if (job.measure && measure.status !== Image.Ready && measure.status !== Image.Error) return false
        if (job.measure && !job.w) {
            if (measure.status === Image.Error) { console.warn("ERROR measure " + job.id); return true }
            job.w = Math.round(measure.implicitWidth)
            job.h = Math.round(measure.implicitHeight)
            console.warn("MEASURE " + job.id + " " + job.w + " " + job.h)
            create()
            return false
        }
        const it = loader.item
        if (!it) return false
        if (job.type === "art" && it.pic.status !== Image.Ready) {
            if (it.pic.status === Image.Error) { console.warn("ERROR image " + job.id); return true }
            return false
        }
        return waited > 2        // icons and text: a few frames settle them
    }
    Timer {
        id: poll
        interval: 15
        repeat: true
        onTriggered: {
            waited++
            if (!win.ready()) { if (waited < 400) return; console.warn("TIMEOUT " + win.job.id) }
            poll.stop()
            const it = loader.item
            if (!it) { win.begin(); return }
            console.warn("SIZE " + win.job.id + " " + it.width + " " + it.height)
            // The whole window content is grabbed (device size = window size x DPR) and cropped to the item by the
            // finalizer: grabbing the small item itself re-scales it by 48/(48/1.4) ~ 1 and the nearest sampler then
            // shifts rows (measured, 04.11); the window path draws the Image 1:1 like the panel does.
            win.contentItem.grabToImage(function (r) {
                if (!r.saveToFile(win.job.out)) console.warn("ERROR save " + win.job.id)
                win.begin()
            })
        }
    }
    Component.onCompleted: {
        const x = new XMLHttpRequest()
        x.open("GET", Qt.resolvedUrl("job.json"))
        x.onreadystatechange = function () {
            if (x.readyState !== 4) return
            win.jobs = JSON.parse(x.responseText)
            console.warn("JOBS " + win.jobs.length + " dpr " + win.devicePixelRatio)
            Qt.callLater(win.begin)
        }
        x.send()
    }
}
QML
}

# ---------------------------------------------------------------- the glue: prepare / finalize / calibrate
write_py() {
cat > "$BOX/oracle.py" <<'PY'
import hashlib, importlib.machinery, importlib.util, json, math, os, re, struct, subprocess, sys
from pathlib import Path

ROOT = Path(os.environ["ORACLE_ROOT"])
FIX = ROOT.parent / "sky-panel/tests/fixtures"
THRESH = ROOT.parent / "sky-panel/bench/oracle/thresholds.json"
DPRS = ["1.0", "1.4"]
REF = 1.4
ICONS = Path("/usr/share/icons")

def load_qtsvg_test():
    spec = importlib.util.spec_from_loader("test_panel_qtsvg", importlib.machinery.SourceFileLoader(
        "test_panel_qtsvg", str(ROOT / "tests/test_panel_qtsvg.py")))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

def slug(text, limit=64):
    text = re.sub(r"[^A-Za-z0-9.=+-]+", "_", text).strip("_")
    return text[:limit].rstrip("_") or "x"

_TOKENS = None
def tokens():
    global _TOKENS
    if _TOKENS is None:
        sys.path.insert(0, str(ROOT / "desktop/share/sky-desktop"))
        import sky_theme
        _TOKENS = dict(sky_theme.tokens())
    return _TOKENS

def fill_tokens(text):
    """The installer (tools/desktop.py) fills @COLOUR_*@ from sky_theme.tokens(); some originals were run uninstalled."""
    for k, v in tokens().items():
        text = text.replace(k, v)
    return text

def svg_size(text):
    root = re.search(r"<svg\b[^>]*>", text).group(0)
    def attr(name):
        m = re.search(r'\s%s="([0-9.]+)(?:px)?"' % name, root)
        return float(m.group(1)) if m else None
    w, h = attr("width"), attr("height")
    if not w or not h:
        return None
    return math.ceil(w), math.ceil(h)       # sky-genmond picture_size: ceil of rsvg's intrinsic size

def png_size(path):
    head = Path(path).read_bytes()[:24]
    return struct.unpack(">II", head[16:24])

def classify(fixture, case, path):
    """(item, role) for an SVG text found at `path` of a case, or None when it is not a panel picture."""
    if not path.startswith("/expected"):
        return None                         # inputs (e.g. genmond.json file-mechanics) are test data, not pictures
    f = fixture
    if f == "audio.json":
        return ("audio-menu", "aux") if case.startswith("speaker_svg") else ("audio", "panel")
    if f == "battery.json": return ("battery", "panel")
    if f == "clock.json": return ("clock", "panel")
    if f == "date.json": return ("date", "panel")
    if f == "glyphs.json": return ("glyphs", "aux")
    if f == "layout.json": return ("layout", "panel")
    if f == "sysicons.json": return ("cpu" if "/cpu/" in "/" + case or case.startswith("svg/cpu") else "memory", "panel")
    if f == "netqd.json":
        tail = path.rsplit("/", 1)[-1]
        if "ping" in tail or case.startswith(("reading_svg", "word_svg")): return ("ping", "panel")
        return ("wifi", "panel")
    return None

def fixture_pictures():
    """Unique pictures of the 0.7 fixtures: key -> dict(kind, item, role, text|file, uses[])"""
    found, order = {}, []
    def add(key, rec, use):
        if key not in found:
            found[key] = dict(rec, uses=[]); order.append(key)
        found[key]["uses"].append(use)
    for f in sorted(FIX.glob("*.json")):
        data = json.loads(f.read_text())
        if not isinstance(data, dict):      # launchers-owner.json is a list of owner data, not a fixture of cases
            continue
        for case in data.get("cases", []):
            def walk(o, p):
                if isinstance(o, dict):
                    for k, v in o.items(): walk(v, p + "/" + k)
                elif isinstance(o, list):
                    for i, v in enumerate(o): walk(v, p + "/%d" % i)
                elif isinstance(o, str) and "<svg" in o[:400]:
                    c = classify(f.name, case["name"], p)
                    if c:
                        key = "svg:" + hashlib.sha1(o.encode()).hexdigest()
                        add(key, dict(kind="svg", item=c[0], role=c[1], text=o), dict(fixture=f.name, case=case["name"], path=p))
            walk(case, "")
    for png in sorted(FIX.glob("*.png")):
        name = png.name
        item = "gpu" if name.startswith("gpu-") else "telegram" if name.startswith("telegram") else "weather" if name.startswith("weather") else None
        if item is None:
            continue
        key = "png:" + hashlib.sha256(png.read_bytes()).hexdigest()
        add(key, dict(kind="png", item=item, role="panel", file=png), dict(fixture="(png file)", case=name, path=""))
    return [(k, found[k]) for k in order]

def label_of(rec):
    u = rec["uses"][0]
    tail = u["path"].replace("/expected", "").strip("/")
    tail = re.sub(r"^(svg|png)$", "", tail)
    return (u["case"] + ("::" + tail if tail else "")) if u["fixture"] != "(png file)" else u["case"]

def build_jobs():
    pics = []                                # list of dicts: id, item, state, kind, src, nat, smooth, ...
    qt = load_qtsvg_test()
    box = Path(os.environ["ORACLE_BOX"])
    (box / "src").mkdir(exist_ok=True)
    for key, rec in fixture_pictures():
        h = key.split(":")[1][:8]
        if rec["kind"] == "svg":
            rec["text"] = fill_tokens(rec["text"])
        item, state = rec["item"], label_of(rec)
        pid = "%s/%s-%s" % (item, slug(state), h)
        e = dict(id=pid, item=item, role=rec["role"], state=state, kind=rec["kind"], smooth=(item == "weather"),
                 type="art", uses=rec["uses"][:12], uses_total=len(rec["uses"]),
                 labels=sorted({label_of(dict(rec, uses=[u])) for u in rec["uses"]})[:300])
        if rec["kind"] == "svg":
            src = box / "src" / (h + ".svg")
            src.write_text(rec["text"])
            e["src"] = "file://" + str(src)
            e["qtsvg_problems"] = qt.qtsvg_problems(rec["text"])
            size = svg_size(rec["text"])
            if size: e["w"], e["h"], e["size_rule"] = size[0], size[1], "ceil(svg width,height) = sky-genmond picture_size"
            else: e["measure"] = True; e["size_rule"] = "artMeasure (QtSvg implicit size, rounded)"
            if item == "layout": e["measure"] = True; e["size_rule"] = "artMeasure (layout badges carry no <size>)"; e.pop("w", None); e.pop("h", None)
        else:
            e["src"] = "file://" + str(rec["file"])
            w, h2 = png_size(rec["file"])
            e["w"], e["h"], e["size_rule"] = w, h2, "PNG IHDR (sky-genmond png_size)"
        e["fixture_png"] = str(rec["file"].relative_to(ROOT)) if rec["kind"] == "png" else None
        pics.append(e)
    # static panel pictures: telegram base art (3 states), Papirus apple / power / launcher, dock icons, texts
    tg = ROOT / "desktop/share/panel-icons"
    for name, state in (("telegram-off.png", "art-off"), ("telegram.png", "art-normal"), ("telegram-accent.png", "art-accent-badge-base")):
        w, h = png_size(tg / name)
        pics.append(dict(id="telegram/%s-%s" % (state, hashlib.sha1((tg / name).read_bytes()).hexdigest()[:8]), item="telegram", role="panel",
                         state=state, kind="png", type="art", smooth=False, src="file://" + str(tg / name), w=w, h=h,
                         size_rule="PNG IHDR", fixture_png=str((tg / name).relative_to(ROOT)),
                         uses=[dict(fixture="desktop/share/panel-icons", case=name, path="")], uses_total=1))
    papirus = ICONS / "Papirus/48x48/apps/basilisk2.svg"
    power = ICONS / "Papirus-Dark/48x48/categories/system-shutdown.svg"
    launch_default = ICONS / "Papirus-Dark/48x48/mimetypes/application-x-executable.svg"
    launch_named = ICONS / "Papirus-Dark/48x48/apps/firefox.svg"
    for p in (papirus, power, launch_default, launch_named):
        if not p.exists():
            sys.exit("missing icon file " + str(p))
    def ext(item, state, kind_, src, w, h, **kw):
        h8 = hashlib.sha1(Path(src).read_bytes()).hexdigest()[:8]
        d = dict(id="%s/%s-%s" % (item, state, h8), item=item, role="panel", state=state, kind="svg", type=kind_,
                 smooth=False, src="file://" + str(src), w=w, h=h, uses=[dict(fixture="(system icon file)", case=str(src), path="")],
                 uses_total=1, system_file=str(src))
        d.update(kw); return d
    pics.append(ext("apple", "idle-opacity-0.62", "art", papirus, 70, 70, opacity=0.62, size_rule="px(70) box (indicator main.qml:569)"))
    pics.append(ext("apple", "active-opacity-1", "art", papirus, 70, 70, opacity=1.0, size_rule="px(70) box (indicator main.qml:569)"))
    pics.append(ext("power", "static", "art", power, 65, 65, size_rule="px(65) (indicator main.qml:581)"))
    pics.append(ext("launcher", "default-icon-application-x-executable", "icon", launch_default, 40, 40, size_rule="Kirigami.Icon px(40)/1.4"))
    pics.append(ext("launcher", "named-icon-firefox", "icon", launch_named, 40, 40, size_rule="Kirigami.Icon px(40)/1.4"))
    for state, op, iop in (("launcher-slot-idle", 0.62, 0.8), ("launcher-slot-hover", 1.0, 0.8), ("running-slot-idle", 0.62, 1.0), ("running-slot-hover", 1.0, 1.0)):
        pics.append(ext("dock", state, "dock", launch_named, 52, 52, opacity=op, iconOpacity=iop, size_rule="Kirigami.Icon 44 logical, scale 1.16, in a 52 box"))
    # text states (Text, not pictures): strip digits and the fallback text
    tok = {"active": "#000000", "urgent": "#0d8ecb", "occupied": "#c6d0d9", "empty": "#3f4a52"}
    for state, colour in tok.items():
        pics.append(dict(id="strip/digits-%s" % state, item="strip", role="panel", state="digits-" + state, kind="text", type="strip", smooth=False,
                         color=colour, bold=state in ("active", "urgent"), opacity=1.0 if state == "active" else 0.62, w=0, h=0,
                         size_rule="Text Diablo 18*1.25 pt tnum, cells 82x5+62 ref px (indicator main.qml:643-675)",
                         uses=[dict(fixture="(indicator Text)", case=state, path="")], uses_total=1))
    for state, text in (("fallback-text-88", "88"), ("fallback-wifi-phone-glyph", "\U000F011C"), ("fallback-cmd-output", "hello 42")):
        item = "wifi" if "wifi" in state else "command"
        pics.append(dict(id="%s/%s" % (item, state), item=item, role="panel", state=state, kind="text", type="text", smooth=False,
                         text=text, color="#48daf9", family="Diablo", pointSize=18, w=0, h=0,
                         size_rule="fallback Text Diablo 18 pt rich text, colour @COLOUR_LIGHT@ (indicator main.qml:552-560)",
                         uses=[dict(fixture="(indicator Text)", case=state, path="")], uses_total=1))
    pics.sort(key=lambda e: e["id"])
    return pics

def prepare(outdir):
    pics = build_jobs()
    ids = [p["id"] for p in pics]
    assert len(ids) == len(set(ids)), "duplicate picture id"
    Path(os.environ["ORACLE_BOX"], "pictures.json").write_text(json.dumps(pics, indent=1, sort_keys=True))
    for dpr in DPRS:
        jobs = []
        for p in pics:
            j = {k: p[k] for k in ("id", "type", "src", "smooth", "w", "h", "opacity", "iconOpacity", "measure", "text", "color", "family", "pointSize", "bold") if k in p}
            if "src" not in j: j["src"] = ""
            j["out"] = str(Path(outdir) / ("dpr" + dpr) / (p["id"] + ".png"))
            Path(j["out"]).parent.mkdir(parents=True, exist_ok=True)
            jobs.append(j)
        Path(os.environ["ORACLE_BOX"], "job-%s.json" % dpr).write_text(json.dumps(jobs))
    print("prepared %d pictures x %d scales" % (len(pics), len(DPRS)))

def finalize(outdir):
    from PIL import Image
    box = Path(os.environ["ORACLE_BOX"])
    pics = json.loads((box / "pictures.json").read_text())
    problems = []
    measured, sizes = {}, {}
    for dpr in DPRS:
        log = (box / ("qml-%s.log" % dpr)).read_text()
        for line in log.splitlines():
            if re.search(r"\b(ERROR|TIMEOUT)\b", line) or "Error" in line and "qml:" not in line and "DONE" not in line:
                problems.append("dpr %s: %s" % (dpr, line))
            m = re.match(r"qml: MEASURE (\S+) (\d+) (\d+)", line)
            if m: measured[m.group(1)] = (int(m.group(2)), int(m.group(3)))
            m = re.match(r"qml: SIZE (\S+) (\S+) (\S+)$", line)
            if m: sizes[(dpr, m.group(1))] = (float(m.group(2)), float(m.group(3)))
        if "qml: DONE %d" % len(pics) not in log:
            problems.append("dpr %s: renderer did not finish (no DONE line)" % dpr)
    manifest = []
    for p in pics:
        if p["id"] in measured:
            p["w"], p["h"] = measured[p["id"]]
        entry = {k: p[k] for k in p if k not in ("src",)}
        entry["scales"] = {}
        for dpr in DPRS:
            f = Path(outdir) / ("dpr" + dpr) / (p["id"] + ".png")
            if not f.exists():
                problems.append("missing " + str(f)); continue
            im = Image.open(f)
            if (dpr, p["id"]) in sizes:                  # crop the window grab to the item's device rect
                lw, lh = sizes[(dpr, p["id"])]
                pw, ph = max(1, round(lw * float(dpr))), max(1, round(lh * float(dpr)))
                if im.size[0] < pw or im.size[1] < ph:
                    problems.append("%s dpr %s: window grab %s smaller than the item %s" % (p["id"], dpr, im.size, (pw, ph)))
                im = im.crop((0, 0, pw, ph)).convert("RGBA")
                im.save(f, optimize=False, compress_level=6)
            else:
                problems.append("%s dpr %s: no SIZE line in the renderer log" % (p["id"], dpr))
            entry["scales"][dpr] = dict(file="dpr%s/%s.png" % (dpr, p["id"]), px=list(im.size), mode=im.mode,
                                        sha256=hashlib.sha256(f.read_bytes()).hexdigest())
            if p["type"] in ("art", "icon") and p.get("w"):
                logical = (p["w"] / REF, p["h"] / REF)
                want = (max(1, round(logical[0] * float(dpr))), max(1, round(logical[1] * float(dpr))))
                if (round(im.size[0]), round(im.size[1])) != want and abs(im.size[0] - want[0]) > 1 or abs(im.size[1] - want[1]) > 1:
                    problems.append("%s dpr %s: picture %s but rule says %s" % (p["id"], dpr, im.size, want))
            if p["kind"] == "svg" and p["role"] == "panel" and p.get("qtsvg_problems"):
                problems.append("%s: QtSvg whitelist: %s" % (p["id"], p["qtsvg_problems"]))
            if im.getbbox() is None and p["item"] not in ("strip",):
                problems.append("%s dpr %s: fully transparent picture" % (p["id"], dpr))
        if p["type"] in ("art", "icon"):
            entry["rule"] = dict(logical=[round(p["w"] / REF, 4), round(p["h"] / REF, 4)] if p.get("w") else None,
                                 sourceSize={d: [max(1, round(p["w"] / REF * float(d))), max(1, round(p["h"] / REF * float(d)))] for d in DPRS} if p.get("w") else None,
                                 smooth=p["smooth"], fillMode="Stretch")
        manifest.append(entry)
    cover = coverage(manifest)
    problems += cover["problems"]
    doc = dict(tool="tests/panel_rust_bench/oracle/render-qtsvg.sh", step="0.6", qt=os.environ.get("ORACLE_QT", ""),
               rule="sourceSize = max(1, round(round(natural*itemScale)/1.4 * dpr)); fillMode Stretch; smooth false except weather; cache false",
               scales=DPRS, backend="QT_QUICK_BACKEND=software, QT_QPA_PLATFORM=offscreen, QT_SCALE_FACTOR=<dpr>",
               count=len(manifest), coverage=cover["table"], pictures=manifest)
    (Path(outdir) / "manifest.json").write_text(json.dumps(doc, indent=1, sort_keys=True) + "\n")
    if problems:
        print("PROBLEMS:"); [print("  " + x) for x in problems]; sys.exit(1)
    print("finalized %d pictures; coverage ok (%d item kinds)" % (len(manifest), len(cover["table"])))

# every item kind of inventory 3.3 (ITM-001..021) and the visible states the originals have; a state is covered when a
# reference whose state label matches the regex exists. "none" = nothing is drawn (no reference possible, said so).
REQUIRED = {
    "apple": [("idle 0.62", r"^idle"), ("hover/popup 1.0", r"^active")],
    "kickoff": "none: invisible stock applet, draws nothing (ITM-002)",
    "spacer": "none: stock panelspacer draws nothing (ITM-003)",
    "gap": "none: blank slot, nothing is drawn (ITM-021)",
    "dock": [("launcher idle", r"^launcher-slot-idle"), ("launcher hover", r"^launcher-slot-hover"), ("running idle", r"^running-slot-idle"), ("running hover", r"^running-slot-hover")],
    "strip": [("active", r"-active$"), ("urgent", r"-urgent$"), ("occupied", r"-occupied$"), ("empty", r"-empty$")],
    "telegram": [("art off", r"^art-off"), ("art normal", r"^art-normal"), ("art accent base", r"^art-accent"), ("badge 1", r"badge-1\.png$"), ("badge 42", r"badge-42\.png$"), ("badge 99+", r"badge-99plus")],
    "wifi": [("signal fan lit levels", r"^write_wifi_icon/signal=\d"), ("offline fan", r"offline"), ("ethernet cable", r"^ethernet_svg"), ("fallback phone glyph", r"fallback-wifi-phone")],
    "ping": [("rtt digits", r"^reading_svg"), ("word (off/...)", r"^word_svg")],
    "cpu": [("level 1..4", r"^svg/cpu/(1|25|26|50|51|75|76|100)$")],
    "memory": [("level 1..4", r"^svg/memory/(1|25|26|50|51|75|76|100)$")],
    "gpu": [("L0", r"gpu-L0"), ("L1", r"gpu-L1"), ("L2", r"gpu-L2"), ("L3", r"gpu-L3"), ("L4", r"gpu-L4")],
    "weather": [("no data", r"nodata"), ("stale offline", r"stale-offline"), ("age 3h boundary", r"age-1080"), ("fresh", r"age-30s"), ("night icon", r"night"), ("temperature", r"temperature")],
    "battery": [("steady", r"^discharging/"), ("charging bolt frames", r"bolt-\d"), ("blink off picture", r"panel-battery-off")],
    "audio": [("volume arcs", r"^svg_for_state/available=True,volume=\d+,muted=False"), ("muted", r"muted=True"), ("recording", r"recording=True")],
    "layout": [("EN", r"names=EN.*name=EN|/EN\.svg"), ("RU", r"name=RU|/RU\.svg"), ("UA", r"name=UA|/UA\.svg")],
    "date": [("en", r"/en/"), ("ru", r"/ru/"), ("ua", r"/ua/")],
    "clock": [("colon on", r"::on$"), ("colon off", r"::off$")],
    "power": [("static", r"^static")],
    "launcher": [("default icon", r"^default-icon"), ("named icon", r"^named-icon")],
    "command": [("output text", r"^fallback-cmd")],
}

def coverage(manifest):
    problems, table = [], {}
    for item, spec in REQUIRED.items():
        if isinstance(spec, str):
            table[item] = dict(drawn=False, reason=spec); continue
        mine = [m for m in manifest if m["item"] == item and len(m["scales"]) == len(DPRS)]
        rows = {}
        for name, rx in spec:
            hit = [m["id"] for m in mine if re.search(rx, m["state"]) or re.search(rx, m["id"]) or any(re.search(rx, l) for l in m.get("labels", []))]
            rows[name] = hit[:3] + (["... +%d" % (len(hit) - 3)] if len(hit) > 3 else [])
            if not hit:
                problems.append("coverage: %s has no reference for state '%s' (/%s/)" % (item, name, rx))
        table[item] = dict(drawn=True, states=rows, pictures=len(mine))
    known = {m["item"] for m in manifest}
    extra = sorted(known - set(REQUIRED) - {"audio-menu", "glyphs"})
    if extra:
        problems.append("items rendered but not in REQUIRED: %s" % extra)
    return dict(problems=problems, table=table)

def calibrate(outdir):
    from PIL import Image, ImageChops, ImageFilter, ImageStat
    box = Path(os.environ["ORACLE_BOX"])
    manifest = json.loads((Path(outdir) / "manifest.json").read_text())
    qt = load_qtsvg_test()
    prepared = {p["id"]: p for p in json.loads((box / "pictures.json").read_text())}
    per_item = {}
    def over_black(a):
        return Image.alpha_composite(Image.new("RGBA", a.size, (0, 0, 0, 255)), a.convert("RGBA")).convert("RGB")
    def stats(a, b, blur):
        a, b = over_black(a), over_black(b)
        if blur:
            a, b = a.filter(ImageFilter.GaussianBlur(1)), b.filter(ImageFilter.GaussianBlur(1))
        d = ImageChops.difference(a, b)
        mae = sum(ImageStat.Stat(d).mean) / 3.0
        grey = ImageChops.lighter(ImageChops.lighter(d.getchannel(0), d.getchannel(1)), d.getchannel(2))
        hist = grey.histogram()
        return mae, max(x[1] for x in d.getextrema()), sum(hist[33:]) / float(a.size[0] * a.size[1])
    skipped = {}
    for pic in manifest["pictures"]:
        if pic["type"] != "art" or pic["role"] != "panel" or pic["item"] in ("dock", "launcher", "strip", "command"):
            skipped[pic["item"]] = skipped.get(pic["item"], 0) + 1
            continue
        for dpr, sc in pic["scales"].items():
            qpng = Image.open(Path(outdir) / sc["file"]).convert("RGBA")
            w, h = qpng.size
            src = prepared[pic["id"]]["src"][7:]
            if pic["kind"] == "svg":
                tmp = box / "rsvg.png"
                subprocess.run(["rsvg-convert", "-w", str(w), "-h", str(h), src, "-o", str(tmp)], check=True)
                other = Image.open(tmp).convert("RGBA")
                op = prepared[pic["id"]].get("opacity")
                if op is not None and op != 1:          # Image.opacity: scale the alpha of the stand-in too
                    other.putalpha(other.getchannel("A").point(lambda v: round(v * op)))
                cands = {"rsvg-convert": other}
            else:
                source = Image.open(src).convert("RGBA")
                if source.size == qpng.size:
                    cands = {"identity (PNG drawn 1:1)": source}
                else:
                    cands = {"PIL " + n + " resize": source.resize(qpng.size, f)
                             for n, f in (("BILINEAR", Image.BILINEAR), ("BOX", Image.BOX), ("HAMMING", Image.HAMMING), ("BICUBIC", Image.BICUBIC))}
            # a PNG scaled by Qt has no known filter: take the closest of the candidates
            name, other = min(cands.items(), key=lambda kv: stats(qpng, kv[1], True)[0])
            if other.size != qpng.size:
                raise SystemExit("size mismatch %s" % pic["id"])
            raw, blurred = stats(qpng, other, False), stats(qpng, other, True)
            r = per_item.setdefault(pic["item"], dict(proxy=set(), raw=[0.0, 0, 0.0], blur=[0.0, 0, 0.0], n=0, kind=pic["kind"]))
            r["proxy"].add(name)
            for key, vals in (("raw", raw), ("blur", blurred)):
                r[key] = [max(r[key][i], vals[i]) for i in range(3)]
            r["n"] += 1
    table = {}
    for item, r in sorted(per_item.items()):
        (rm, rx, rb), (bm, bx, bb) = r["raw"], r["blur"]
        exact = r["kind"] == "png" and rx <= 2
        table[item] = dict(
            measured=dict(raw=dict(mae=round(rm, 4), max_delta=rx, bad_fraction_gt32=round(rb, 5)),
                          blurred_r1=dict(mae=round(bm, 4), max_delta=bx, bad_fraction_gt32=round(bb, 5)),
                          comparisons=r["n"], against=sorted(r["proxy"])),
            threshold=dict(
                size="exact (same pixel width and height as the reference)",
                compare="composite both over black, GaussianBlur(radius 1) both, per-channel abs difference",
                mae=round(max(bm * 1.5, 0.25), 3),
                max_delta=min(255, max(int(math.ceil(bx * 1.25)), 16)),
                bad_fraction_gt32=round(max(bb * 1.5, 0.002), 4),
                raw_unblurred=dict(mae=round(max(rm * 1.5, 0.25), 3), max_delta=min(255, max(int(math.ceil(rx * 1.25)), 16)),
                                   bad_fraction_gt32=round(max(rb * 1.5, 0.002), 4))),
            note=("raster picture: drawn 1:1 at DPR 1.4 (identity: reference differs from the PNG only by Qt's premultiplied-alpha rounding); at DPR 1.0 Qt scales it, the reference is what Qt drew"
                  if r["kind"] == "png" else
                  "SVG item: thresholds = 1.5x the largest difference measured between QtSvg and rsvg-convert over all its pictures at both scales; re-measure against the real Rust rasteriser when it exists (resvg/tiny-skia is not installed here)"))
    for item in ("dock", "launcher"):
        table[item] = dict(measured=None, threshold=dict(size="exact", compare="as the other items", mae=6.0, max_delta=96, bad_fraction_gt32=0.05),
                           note="Kirigami.Icon (icon engine, scale 1.16 for dock): not calibrated against another rasteriser; generous placeholder, tighten when the Rust icon path exists")
    for item in ("strip", "command"):
        table[item] = dict(measured=None, threshold=dict(size="exact", compare="as the other items", mae=0.0, max_delta=0, bad_fraction_gt32=0.0),
                           note="Text through Qt (software glyph raster, Diablo): only comparable with the SAME Qt text stack; a Rust text path needs its own tolerance, decided when step 1.6 has a glyph renderer (not measured here)")
    for item in ("audio-menu", "glyphs"):
        if item in {p["item"] for p in manifest["pictures"]}:
            table[item] = dict(measured=None, threshold=None, note="auxiliary picture (menu / glyph-metric fixture); not a panel item, no panel threshold")
    doc = {
        "step": "0.6",
        "method": "Picture oracle = what Qt draws (critique #6). Per item: mean abs error over the RGB planes (composited over black), max channel delta, fraction of pixels whose max channel delta > 32. A Rust picture passes when size is exact and all three are <= the threshold. Thresholds come from `render-qtsvg.sh --calibrate`: the largest difference between the QtSvg reference and a second rasteriser (rsvg-convert for SVG, PIL resize for PNG) over every picture of the item and both scales, x1.5 (floors: mae 0.25, max_delta 64, bad_fraction 0.002); exact (0) when the two agree bit for bit.",
        "caveats": [
            "The reference is drawn by the Qt SOFTWARE scene graph (offscreen); the live panel uses the GPU scene graph. Image textures drawn 1:1 are identical; fractional placement is not part of the picture oracle (layout geometry has its own oracle, 0.5).",
            "No Rust rasteriser exists yet: SVG thresholds are calibrated on rsvg-convert as a stand-in and must be re-measured when 1.x has the real renderer (the number to check is `measured` vs the Rust diff).",
            "Text items (strip digits, fallback text) are Qt glyph rasters; Diablo is taken from desktop/share/fonts."],
        "whitelist_source": "tests/test_panel_qtsvg.py (qtsvg_problems)",
        "qtsvg_whitelist": {"elements": sorted(qt.ELEMENTS), "attributes": sorted(qt.ATTRIBUTES),
                            "rules": ["root is the only <svg> (nested <svg> draws nothing)", "root has width, height and viewBox", "no <use>, <clipPath>, <filter>, <pattern>, <marker>, <symbol>, <image>, <style>, <foreignObject>, animation",
                                      "every url(#id) points to an id in the file", "no unrendered @TOKEN@", "the generators are QtSvg-safe on purpose: flattened outlines, no clip-path / mask"]},
        "picture_size_rule": "natural = ceil(svg width,height) or the PNG IHDR; logical = round(natural*itemScale)/1.4; pixels = max(1, round(logical*dpr)); smooth only for weather",
        "items": table,
        "uncalibrated_pictures": skipped,
    }
    THRESH.write_text(json.dumps(doc, indent=1, sort_keys=True) + "\n")
    print("thresholds.json written: %d items" % len(table))

if __name__ == "__main__":
    {"prepare": prepare, "finalize": finalize, "calibrate": calibrate}[sys.argv[1]](sys.argv[2])
PY
}

# ---------------------------------------------------------------- run
render_into() {
    local out=$1
    rm -rf "$out"; mkdir -p "$out"
    write_qml; write_py
    export ORACLE_ROOT=$ROOT ORACLE_BOX=$BOX
    python3 -I "$BOX/oracle.py" prepare "$out"
    # dead session bus, private dirs, offscreen software rendering: nothing can reach the live session
    mkdir -p "$BOX/home" "$BOX/config" "$BOX/cache" "$BOX/data" "$BOX/run"; chmod 700 "$BOX/run"
    # Fonts exactly as the live session sees them (P62): the SYSTEM fontconfig (/etc/fonts/fonts.conf and conf.d: hintslight,
    # antialias, lcdfilter default ...) plus the owner's ~/.config/fontconfig copied into the private XDG_CONFIG_HOME (the
    # system fonts.conf includes it through prefix="xdg"), plus the repo font files (identical to ~/.local/share/fonts, the
    # installer copies them). The copy is read-only for the run; a missing owner dir is an error, not a silent default.
    local OWNER_FC="${ORACLE_OWNER_FONTCONFIG:-$HOME/.config/fontconfig}" OWNER_KDEGLOBALS="${ORACLE_OWNER_KDEGLOBALS:-$HOME/.config/kdeglobals}"
    [ -d "$OWNER_FC/conf.d" ] || { echo "render-qtsvg: no $OWNER_FC/conf.d (the owner's fontconfig is part of the oracle)" >&2; exit 1; }
    rm -rf "$BOX/config/fontconfig"; mkdir -p "$BOX/config"
    cp -rL "$OWNER_FC" "$BOX/config/fontconfig"
    # kdeglobals: only the font keys of [General]. The Plasma platform theme (plasma-integration 6.8.2) has no hinting /
    # antialiasing / subpixel code (grepped), so no font-rendering key lives there; the copy is for the default font only.
    if [ -f "$OWNER_KDEGLOBALS" ]; then
        python3 -I - "$OWNER_KDEGLOBALS" "$BOX/config/kdeglobals" <<'PYK'
import sys
keep = ("font", "fixed", "smallestReadableFont", "toolBarFont", "menuFont", "activeFont")
out, sec = [], None
for line in open(sys.argv[1], encoding="utf-8"):
    t = line.strip()
    if t.startswith("["):
        sec = t
        continue
    if sec == "[General]" and "=" in t and t.split("=", 1)[0] in keep:
        out.append(line)
open(sys.argv[2], "w", encoding="utf-8").write("[General]\n" + "".join(out))
PYK
    fi
    cat > "$BOX/fonts.conf" <<FC
<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig><include>/etc/fonts/fonts.conf</include><dir>$ROOT/desktop/share/fonts</dir><cachedir>$BOX/cache/fontconfig</cachedir></fontconfig>
FC
    local dpr
    for dpr in 1.0 1.4; do
        cp "$BOX/job-$dpr.json" "$BOX/job.json"
        env -i PATH="$PATH" HOME="$BOX/home" XDG_CONFIG_HOME="$BOX/config" XDG_CACHE_HOME="$BOX/cache" XDG_DATA_HOME="$BOX/data" \
            XDG_RUNTIME_DIR="$BOX/run" XDG_DATA_DIRS=/usr/share XDG_CONFIG_DIRS=/etc/xdg \
            DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
            XDG_CURRENT_DESKTOP=KDE QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_FORCE_STDERR_LOGGING=1 QML_XHR_ALLOW_FILE_READ=1 \
            QT_SCALE_FACTOR="$dpr" QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough QT_ENABLE_HIGHDPI_SCALING=1 \
            FONTCONFIG_FILE="$BOX/fonts.conf" LC_ALL=C.UTF-8 TZ=UTC \
            timeout 600 qml6 "$BOX/render.qml" >"$BOX/qml-$dpr.log" 2>&1 || { tail -20 "$BOX/qml-$dpr.log" >&2; echo "qml6 failed at dpr $dpr" >&2; exit 1; }
    done
    ORACLE_QT=$(qml6 --version 2>&1 | head -1) python3 -I "$BOX/oracle.py" finalize "$out"
}

case $MODE in
    render)
        render_into "$OUT"
        echo "pictures: $OUT" ;;
    check)
        render_into "$BOX/check-out"
        diff -r "$BOX/check-out" "$OUT" >/dev/null && echo "render-qtsvg --check: identical to $OUT" || { echo "render-qtsvg --check: DRIFT versus $OUT" >&2; diff -rq "$BOX/check-out" "$OUT" | head -20 >&2; exit 1; } ;;
    determinism)
        render_into "$BOX/run-a"
        # fresh BOX state for the second run (private dirs, caches): a second full invocation of the same script path
        cp -r "$BOX/run-a" "$BOX/keep-a"
        render_into "$BOX/run-b"
        n=0; bad=0
        while IFS= read -r f; do
            n=$((n+1)); cmp -s "$BOX/keep-a/$f" "$BOX/run-b/$f" || { echo "DIFFERENT: $f" >&2; bad=$((bad+1)); }
        done < <(cd "$BOX/keep-a" && find . -type f | sort)
        [ "$(cd "$BOX/run-b" && find . -type f | wc -l)" = "$n" ] || { echo "file count differs" >&2; bad=$((bad+1)); }
        echo "determinism: $n files compared, $bad different"; [ "$bad" = 0 ] ;;
    calibrate)
        write_py; export ORACLE_ROOT=$ROOT ORACLE_BOX=$BOX
        # calibrate needs the extracted svg sources and pictures.json: prepare into a throwaway dir first
        python3 -I "$BOX/oracle.py" prepare "$BOX/_prep" >/dev/null
        python3 -I "$BOX/oracle.py" calibrate "$OUT" ;;
esac
