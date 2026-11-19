# parity: DCK-002
# parity: DCK-003
# parity: PJS-010
# parity: PJS-014
# parity: G1-201
# parity: G1-202
# parity: G1-203
# parity: G1-204
# parity: G1-205
# launchers (plan step 3.6): the Rust panel is the single writer of launchers.json. In the bench profile (private XDG_CONFIG_HOME, a
# copy of the RECORDED owner's file rust/sky-panel/tests/fixtures/launchers-owner-live.json: 8 entries, 05.11) the scenario checks, in
# the real panel process (the owner's live ~/.config file is not read: he changes it - 11.11 moved dolphin - and the six operations
# below assume its content, so an expectation built from the live file would move with every edit of his; the fixture keeps it fixed):
#   (1) import at start, read-only: `launchers-model origin=start` carries exactly the fixture's 8 entries;
#   (2) the panel writes: the bench seam SKY_BENCH_LAUNCHERS_OPS (pin, pin for activities, reorder, unpin, unpin from an activity, applied
#       once after the import was reported) -> six `launchers-write` lines, and the FILE equals an independently written expectation
#       (Python's json.dumps of the list the six operations must give), no temporary file left;
#   (3) the model follows edits by others: a genmond-style write (tmp + os.replace), an in-place edit, an invalid text (since cb202938,
#       owner 11.11 "the dock stayed empty and nothing could be pinned": the panel keeps it beside as launchers.json.broken, writes its
#       default set, logs one `launchers-set-aside` and the model follows the default list), and the file removed;
#   (4) restart after kill -9 with debris (a half temporary file, a stale lock): the import shows the file as it was, nothing is written.
# THE GENMOND MIRROR IS ABSENT in this bench: no sky-genmond runs (the scenario never starts it), and the bench's config directory is
# private, so the live genmond (which writes ~/.config) cannot touch it. The two-writer interleaving is covered by the CARGO test
# `the_real_genmond_writer_between_our_writes_is_seen_and_kept` (the real sky-genmond function), not here.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=''
source "$here/lib/fakes.sh"
# the panel's default set (what it writes in place of a set-aside file; its own log line in BENCH-D, 19.11: count=4, this order)
LDEFAULT='applications:kitty.desktop|applications:firefox-developer-edition.desktop|applications:org.kde.dolphin.desktop|applications:rustdesk.desktop'
LA='11111111-2222-3333-4444-555555555555'; LB='66666666-7777-8888-9999-aaaaaaaaaaaa'; LC='cccccccc-dddd-eeee-ffff-000000000000'
scenario_prepare() {
    scene_fakes    # fresh weather cache (no fetch), fake proc/gpu/power: the panel starts with every source, nothing needs the network
    mkdir -p -m 700 "$XDG_CONFIG_HOME/sky-desktop"
    cp "$here/../../rust/sky-panel/tests/fixtures/launchers-owner-live.json" "$XDG_CONFIG_HOME/sky-desktop/launchers.json" || { echo 'FAIL: the recorded owner file (fixture) is missing'; exit 2; }
    sha256sum <"$XDG_CONFIG_HOME/sky-desktop/launchers.json" | cut -d' ' -f1 >"$PANEL_BENCH_DIR/launchers.owner.sha"
    export SKY_BENCH_LAUNCHERS_OPS="known:$LA,$LB,$LC;add:applications:bench-new.desktop;addto:$LA:applications:bench-act.desktop;addto:$LB:applications:bench-act.desktop;move:0:3;remove:applications:rustdesk.desktop;removefrom:$LA:applications:bench-act.desktop"
}
# lentries <log> <origin> <from-line>: the entries of the LAST launchers-model line of that origin after the line, '|' joined, `\n` as text
lentries() {
    python3 - "$1" "$2" "$3" <<'PY'
import json, re, sys
log, origin, start = sys.argv[1], sys.argv[2], int(sys.argv[3])
last = None
with open(log, errors="replace") as f:
    for i, line in enumerate(f):
        if i < start or "event=launchers-model " not in line or f"origin={origin} " not in line:
            continue
        m = re.search(r'entries=("(?:[^"\\]|\\.)*"|\S*)', line)
        raw = m.group(1)
        last = json.loads(raw) if raw.startswith('"') else raw
print("NONE" if last is None else last)
PY
}
# lfile: the entries of the FILE the same way (strict: it must be a list of strings), or INVALID / ABSENT
lfile() {
    python3 - "$XDG_CONFIG_HOME/sky-desktop/launchers.json" <<'PY'
import json, sys
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        v = json.load(f)
except FileNotFoundError:
    print("ABSENT"); sys.exit()
except ValueError:
    print("INVALID"); sys.exit()
print("INVALID" if not isinstance(v, list) or not all(isinstance(x, str) for x in v) else "|".join(x.replace("\n", "\\n") for x in v))
PY
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 owner_list n sha_before sha_after LJSON=$XDG_CONFIG_HOME/sky-desktop/launchers.json
    owner_list=$(python3 -c 'import json,sys; print("|".join(json.load(open(sys.argv[1]))))' "$here/../../rust/sky-panel/tests/fixtures/launchers-owner-live.json")
    echo "GENMOND_MIRROR_IN_BENCH=absent (no sky-genmond is started here; XDG_CONFIG_HOME=$XDG_CONFIG_HOME is private, not $HOME/.config)"
    [[ $XDG_CONFIG_HOME != "$HOME/.config" ]] || { echo 'FAIL: the bench config directory is the live one'; return 1; }
    sleep 2
    # (1) import at start
    expect_ev 0 'event=launchers-model origin=start state=list count=8 ' 1 'import at start: 8 entries' || rc=1
    [[ $(lentries "$PANEL_LOG" start 0) == "$owner_list" ]] && echo 'OK   import = the owners 8 entries, in order' || { echo "FAIL: import differs: $(lentries "$PANEL_LOG" start 0)"; rc=1; }
    expect_ev 0 'event=source-failed .*launchers' 0 'launchers source started' || rc=1
    # (2) the panel writes (six operations of the seam)
    expect_ev 0 'event=launchers-write op=[a-z]+.* wrote=true external=false' 6 'six operations wrote, none on a foreign picture' || rc=1
    expect_ev 0 'event=launchers-write-failed' 0 'no operation failed' || rc=1
    python3 - "$here/../../rust/sky-panel/tests/fixtures/launchers-owner-live.json" "$LA" "$LB" "$PANEL_BENCH_DIR/launchers.expected" <<'PY'
import json, sys
l = json.load(open(sys.argv[1]))                      # the owner's list
a, b = sys.argv[2], sys.argv[3]
l.append("applications:bench-new.desktop")            # add
l.append(f"[{a}]\napplications:bench-act.desktop")    # addto A: new launcher for one activity
l[-1] = f"[{a},{b}]\napplications:bench-act.desktop"  # addto B: the set grows to {A,B}
l.insert(3, l.pop(0))                                 # move 0 -> 3
l.remove("applications:rustdesk.desktop")             # remove
l[-1] = f"[{b}]\napplications:bench-act.desktop"      # removefrom A: {B} is left
with open(sys.argv[4], "w") as out:
    out.write(json.dumps(l, separators=(",", ":")) + "\n")
PY
    if cmp -s "$LJSON" "$PANEL_BENCH_DIR/launchers.expected"; then echo 'OK   the file the panel wrote equals the expectation (json.dumps of the six operations), byte for byte'
    else echo "FAIL: file differs from the expectation"; echo "     want: $(cat "$PANEL_BENCH_DIR/launchers.expected")"; echo "     got:  $(cat "$LJSON")"; rc=1; fi
    [[ ! -e $LJSON.tmp-sky-panel ]] && echo 'OK   no temporary file left' || { echo 'FAIL: temporary file left'; rc=1; }
    [[ $(stat -c %a "$XDG_CONFIG_HOME/sky-desktop") == 700 ]] && echo 'OK   directory mode 700' || { echo "FAIL: directory mode $(stat -c %a "$XDG_CONFIG_HOME/sky-desktop")"; rc=1; }
    expect_ev 0 'event=launchers-model origin=external' 0 'the panel does not report its own writes as foreign edits' || rc=1
    # (3) the model follows others
    n=$(log_n); mark 'external replace'
    python3 - "$LJSON" <<'PY'
import json, os, sys
p = sys.argv[1]                                       # what sky-genmond's sync_shared_launchers does: tmp + os.replace
with open(p + ".tmp", "w", encoding="utf-8") as out:
    json.dump(["applications:ext-a.desktop", "applications:Привіт.desktop"], out, separators=(",", ":")); out.write("\n")
os.replace(p + ".tmp", p)
PY
    sleep 1
    expect_ev "$n" 'event=launchers-model origin=external state=list count=2 ' 1 'rename by another writer: the model follows' || rc=1
    [[ $(lentries "$PANEL_LOG" external "$n") == $'applications:ext-a.desktop|applications:Привіт.desktop' || $(lentries "$PANEL_LOG" external "$n") == 'applications:ext-a.desktop|applications:Привіт.desktop' ]] && echo 'OK   the followed list equals what was written' || { echo "FAIL: followed $(lentries "$PANEL_LOG" external "$n")"; rc=1; }
    n=$(log_n); mark 'external in-place'
    printf '["applications:in-place.desktop"]\n' >"$LJSON"; sleep 1
    expect_ev "$n" 'event=launchers-model origin=external state=list count=1 ' 1 'in-place edit: the model follows' || rc=1
    n=$(log_n); mark 'external invalid'
    rm -f "$LJSON.broken"
    printf '{"not":"a list"}' >"$LJSON"; sleep 1
    expect_ev "$n" 'event=launchers-set-aside kept=[^ ]*/sky-desktop/launchers\.json\.broken ' 1 'invalid text is set aside, once' || rc=1
    expect_ev "$n" 'event=launchers-model origin=external state=invalid ' 0 'the invalid text is not taken as the model' || rc=1
    expect_ev "$n" 'event=launchers-model origin=external state=list count=4 ' 1 'the model follows the default set' || rc=1
    [[ $(cat "$LJSON.broken" 2>/dev/null) == '{"not":"a list"}' ]] && echo 'OK   the invalid text is kept as launchers.json.broken, byte for byte' || { echo "FAIL: launchers.json.broken: $(cat "$LJSON.broken" 2>&1)"; rc=1; }
    [[ $(lfile) == "$LDEFAULT" ]] && echo 'OK   the file now holds the default set' || { echo "FAIL: the file after the set-aside: $(lfile)"; rc=1; }
    n=$(log_n); mark 'external removed'
    rm -f "$LJSON"; sleep 1
    expect_ev "$n" 'event=launchers-model origin=external state=absent count=0 ' 1 'file removed: absent' || rc=1
    n=$(log_n); mark 'external restored'
    printf '["applications:kitty.desktop","applications:firefox-developer-edition.desktop"]\n' >"$LJSON"; sleep 1
    expect_ev "$n" 'event=launchers-model origin=external state=list count=2 ' 1 'restored' || rc=1
    # (4) kill -9 with debris, restart without the seam: import only, nothing written
    mark 'kill -9'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    printf '["applications:half' >"$LJSON.tmp-sky-panel"; : >"$LJSON.lock"
    sha_before=$(sha256sum <"$LJSON" | cut -d' ' -f1)
    unset SKY_BENCH_LAUNCHERS_OPS
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    sleep 2
    expect_ev 0 'event=launchers-model origin=start state=list count=2 ' 1 'restart: import of the file as it was' || rc=1
    expect_ev 0 'event=launchers-write' 0 'restart wrote nothing' || rc=1
    sha_after=$(sha256sum <"$LJSON" | cut -d' ' -f1)
    [[ $sha_before == "$sha_after" ]] && echo 'OK   the file is byte-identical after the restart' || { echo 'FAIL: the file changed at restart'; rc=1; }
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
