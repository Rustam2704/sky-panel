#!/usr/bin/env python3
"""Helper of scenarios/unit.sh (plan step 5.5, REGISTER P80): drives a PRIVATE `systemd --user` manager from OUTSIDE the bench's bwrap.

Why a server and a client: inside the kwin-bench bwrap (`--unshare-pid`) `systemctl --user` cannot talk to ANY systemd --user manager that
lives outside that pid namespace: the manager's private socket authenticates the peer by its pid and the pid of a process in another pid
namespace is not resolvable ("Failed to connect to user scope bus via local transport: No data available"; measured 05.11: the same call
works in a bwrap WITHOUT --unshare-pid, with --unshare-ipc, with --tmpfs /run/user/UID). A manager started inside the namespace cannot write
cgroups (read-only /sys/fs/cgroup). So the manager and every systemctl call live outside, in this server, and the scenario inside the bench
talks to the server over a plain unix socket in /tmp (a file socket crosses pid namespaces).

  unitcheck.py serve RT CFG SOCK      start the manager (XDG_RUNTIME_DIR=RT, XDG_CONFIG_HOME=CFG), listen on SOCK, until `quit` or SIGTERM
                                      (the server asks for SIGTERM when its parent, the bench driver, dies: PR_SET_PDEATHSIG)
  unitcheck.py call SOCK VERB [ARG..] one request; prints the JSON reply; exit 0 when "ok"
  unitcheck.py ctl SOCK ARG..         `systemctl --user ARG..` on the private manager: its stdout/stderr as they are, its exit code
Verbs: ctl ARG..   `systemctl --user ARG..` on the private manager (first word from a short allow-list)
       kill-once UNIT        kill -9 the main process once; JSON with kill time, restart time (ExecMainStart of the new process), detection
       burst UNIT N          N kills, each as soon as the restarted main process runs; JSON per kill (the pause systemd announced,
                             RestartUSecNext, and the measured one) and the unit state right after the last restart
       quit                  `systemctl --user exit`, the server ends
  unitcheck.py unmix IN OUT           separate the panel's own `sky-panel: event=` lines from libwayland's WAYLAND_DEBUG lines where the two writers (one stderr)
                                      interleaved inside a line, so lib/wlcheck.py reads whole wire lines
  unitcheck.py flap EVENTS KILL_MS BASELINE   flap numbers from the KWin monitor log (lines `RUSTFLAP <ms> <tag> <class> <output> <areas>`)
Only the private manager is addressed (its socket is in RT); the live manager is never touched, no scope is made in it."""
import ctypes
import json
import os
import signal
import socket
import subprocess
import sys
import time

ALLOWED = {"show", "cat", "start", "stop", "reset-failed", "daemon-reload", "is-system-running", "is-active", "status", "list-units",
           "kill", "restart", "enable", "disable", "is-enabled", "is-failed", "list-unit-files"}


class Stop(Exception):
    """Raised by the SIGTERM handler: it interrupts the blocking accept(), so the server needs no wake-up timer."""


CFG = None   # the private unit directory (set by serve): enable/disable of a unit must never be able to fall back to ~/.config/systemd/user


def clean_env(rt):
    env = {k: v for k, v in os.environ.items() if k not in ("DBUS_SESSION_BUS_ADDRESS", "WAYLAND_DISPLAY", "DISPLAY", "XDG_CONFIG_HOME")}
    env["XDG_RUNTIME_DIR"] = rt
    if CFG:
        env["XDG_CONFIG_HOME"] = CFG
    return env


def ctl(rt, *args, timeout=20):
    return subprocess.run(["systemctl", "--user", *args], env=clean_env(rt), capture_output=True, text=True, timeout=timeout)


def show(rt, unit, *props):
    out = ctl(rt, "show", unit, "-p", ",".join(props)).stdout
    return dict(line.split("=", 1) for line in out.splitlines() if "=" in line)


def mono_to_epoch_ms(usec):
    """CLOCK_MONOTONIC microseconds -> epoch milliseconds (both clocks read on the same host now)."""
    return (time.time() - time.monotonic()) * 1000 + int(usec) / 1000


UNITS_USEC = {"us": 1, "ms": 1_000, "s": 1_000_000, "min": 60_000_000, "h": 3_600_000_000}


def timespan_usec(text):
    """systemctl show's timespan (`200ms`, `1.329s`, `1min 30s`, `infinity`) -> microseconds (None for infinity / empty)."""
    import re
    parts = re.findall(r"(\d+(?:\.\d+)?)(us|ms|s|min|h)\b", text or "")
    return sum(float(n) * UNITS_USEC[u] for n, u in parts) if parts else None


def next_start_bound(rt, unit):
    """The unit's own bound of its next automatic start, read BEFORE the kill: the pause systemd will wait now (RestartUSecNext: it grows
    with NRestarts by RestartSteps up to RestartMaxDelaySec) + the start up to READY (TimeoutStartUSec; after it systemd itself fails the
    start). Returns (seconds, RestartUSecNext as systemd prints it)."""
    props = show(rt, unit, "RestartUSecNext", "RestartUSec", "TimeoutStartUSec")
    pause = props.get("RestartUSecNext") or props.get("RestartUSec", "")
    start = timespan_usec(props.get("TimeoutStartUSec"))
    return ((timespan_usec(pause) or 0) + (start or 90_000_000)) / 1e6, pause


def wait_running(rt, unit, before):
    """Wait for the unit's own next start after a kill: NRestarts above `before["NRestarts"]` and the unit active (Type=notify: READY)
    with a main pid other than `before["MainPID"]`. The properties are read in 5 ms steps (a test harness measuring a restart, not the
    panel); the only bound is the unit's own (next_start_bound, read before the kill and passed in `before["bound_s"]`), past it systemd
    has failed the start itself. Returns (epoch ms of the detection, props) or (None, props)."""
    end = time.monotonic() + before["bound_s"]
    props = {}
    while time.monotonic() < end:
        props = show(rt, unit, "ActiveState", "SubState", "MainPID", "ExecMainStartTimestampMonotonic", "NRestarts", "Result")
        if (int(props.get("NRestarts") or 0) > int(before["NRestarts"] or 0) and props.get("ActiveState") == "active"
                and props.get("MainPID") not in ("0", before["MainPID"])):
            return time.time() * 1000, props
        if props.get("ActiveState") == "failed":
            return None, props
        time.sleep(0.005)
    return None, props


def before_kill(rt, unit):
    before = show(rt, unit, "MainPID", "NRestarts")
    before["bound_s"], before["pause"] = next_start_bound(rt, unit)
    return before


def comm_of(pid):
    try:
        with open(f"/proc/{pid}/comm", encoding="utf-8") as source:
            return source.read().strip()
    except OSError:
        return ""


def descendants(pid):
    found = []
    try:
        for task in os.listdir(f"/proc/{pid}/task"):
            with open(f"/proc/{pid}/task/{task}/children", encoding="utf-8") as source:
                for child in source.read().split():
                    found.append(child)
                    found.extend(descendants(child))
    except OSError:
        pass
    return found


def panel_process(main_pid, limit=3.0):
    """The process to crash: the sky-panel itself. The unit's main process is the bench's bwrap wrapper (the drop-in), its child is the panel;
    waits (5 ms steps) until the child exists. Returns (pid, comm); falls back to the main process when the unit runs the panel directly."""
    end = time.monotonic() + limit
    while time.monotonic() < end:
        if comm_of(main_pid) == "sky-panel":
            return main_pid, "sky-panel"
        for child in descendants(main_pid):
            if comm_of(child) == "sky-panel":
                return child, "sky-panel"
        time.sleep(0.005)
    return main_pid, comm_of(main_pid)


def kill_panel(main_pid):
    """kill -9 of the panel process (the signal a crash or the OOM killer delivers). Returns (pid, comm) of the killed process."""
    pid, comm = panel_process(main_pid)
    os.kill(int(pid), signal.SIGKILL)
    return pid, comm


def kill_once(rt, unit):
    before = before_kill(rt, unit)
    t_kill = time.time() * 1000
    killed, comm = kill_panel(before["MainPID"])
    detect, props = wait_running(rt, unit, before)
    result = {"ok": detect is not None, "kill_ms": t_kill, "old_pid": before["MainPID"], "killed_pid": killed, "killed_comm": comm,
              "new_pid": props.get("MainPID"), "state": props.get("ActiveState"), "nrestarts": props.get("NRestarts")}
    if detect is not None:
        started = mono_to_epoch_ms(props["ExecMainStartTimestampMonotonic"])
        result.update(restart_exec_ms=round(started - t_kill, 1), detect_ms=round(detect - t_kill, 1))
    return result


def burst(rt, unit, count):
    steps = []
    for number in range(1, count + 1):
        before = before_kill(rt, unit)
        t_kill = time.time() * 1000
        kill_panel(before["MainPID"])
        detect, props = wait_running(rt, unit, before)
        step = {"kill": number, "old_pid": before["MainPID"], "restarted": detect is not None, "state": props.get("ActiveState"),
                "new_pid": props.get("MainPID"), "pause_next": before["pause"], "bound_s": round(before["bound_s"], 1)}
        if detect is not None:
            step["restart_exec_ms"] = round(mono_to_epoch_ms(props["ExecMainStartTimestampMonotonic"]) - t_kill, 1)
        steps.append(step)
        if detect is None:
            break
    # read right after the last restart was seen: the unit is in the state the loop left (no fixed wait)
    final = show(rt, unit, "ActiveState", "SubState", "Result", "NRestarts", "MainPID")
    return {"ok": True, "steps": steps, "after": final}


def handle(rt, request):
    verb, args = request["verb"], request.get("args", [])
    if verb == "ctl":
        if not args or args[0] not in ALLOWED:
            return {"ok": False, "error": f"not allowed: {args[:1]}"}
        done = ctl(rt, *args)
        return {"ok": done.returncode == 0, "rc": done.returncode, "out": done.stdout, "err": done.stderr}
    if verb == "kill-once":
        return kill_once(rt, args[0])
    if verb == "burst":
        return burst(rt, args[0], int(args[1]))
    return {"ok": False, "error": f"unknown verb {verb}"}


def make_deletable(rt):
    """systemd leaves mode-000 stubs in RT/systemd/inaccessible; the driver's `rm -rf` of the run dir needs them writable."""
    for sub in ("systemd/inaccessible", "systemd/inaccessible/dir"):
        try:
            os.chmod(os.path.join(rt, sub), 0o700)
        except OSError:
            pass


def on_term(_signo, _frame):
    raise Stop()


def serve(rt, cfg, sock_path):
    global CFG
    CFG = cfg
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl(1, signal.SIGTERM, 0, 0, 0)       # PR_SET_PDEATHSIG: the bench driver died -> we are asked to stop
    if os.getppid() == 1:
        return 1
    signal.signal(signal.SIGTERM, on_term)
    env = clean_env(rt)
    env["XDG_CONFIG_HOME"] = cfg
    log = open(os.path.join(os.path.dirname(rt), "manager.log"), "ab")
    manager = subprocess.Popen(["/usr/lib/systemd/systemd", "--user", "--unit=bench.target"], env=env, start_new_session=True,
                               stdout=log, stderr=subprocess.STDOUT)
    try:
        for _ in range(100):
            if os.path.exists(os.path.join(rt, "systemd/private")) and ctl(rt, "is-system-running").stdout.strip() in ("running", "degraded"):
                break
            time.sleep(0.1)
        else:
            print("manager did not come up", file=sys.stderr)
            return 1
        if os.path.exists(sock_path):
            os.unlink(sock_path)
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(sock_path)
        listener.listen(4)
        while True:
            conn, _ = listener.accept()           # blocks; SIGTERM raises Stop out of it
            with conn:
                try:
                    request = json.loads(conn.makefile("r", encoding="utf-8").readline())
                    if request.get("verb") == "quit":
                        conn.sendall(b'{"ok": true}\n')
                        return 0
                    conn.sendall((json.dumps(handle(rt, request)) + "\n").encode())
                except (OSError, ValueError, KeyError, IndexError, subprocess.TimeoutExpired) as error:
                    try:
                        conn.sendall((json.dumps({"ok": False, "error": repr(error)}) + "\n").encode())
                    except OSError:
                        pass
    except Stop:
        return 0
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        ctl(rt, "exit")
        try:
            manager.wait(timeout=8)
        except subprocess.TimeoutExpired:
            manager.kill()
            manager.wait()
        make_deletable(rt)
        try:
            os.unlink(sock_path)
        except OSError:
            pass


def call(sock_path, verb, args):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(None)   # a burst lasts as long as the unit's pauses; a server that dies closes the socket (EOF)
        client.connect(sock_path)
        client.sendall((json.dumps({"verb": verb, "args": args}) + "\n").encode())
        reply = client.makefile("r", encoding="utf-8").readline()
    return json.loads(reply)


def unmix(source_path, target_path):
    """Two writers share one stderr: libwayland writes `[ts][rs]` then ` -> request(args)` in pieces, the panel writes whole event lines.
    An event line can land (a) after `[ts][rs]` (the request text follows on the next line) or (b) after the request text (its newline
    follows). Writes the event line first and the wire line whole."""
    import re
    pending = None
    with open(source_path, encoding="utf-8", errors="replace") as source, open(target_path, "w", encoding="utf-8") as target:
        for raw in source:
            line = raw.rstrip("\n")
            if pending is not None and line.startswith(" ->"):
                target.write(pending + line + "\n")
                pending = None
                continue
            if pending is not None:
                target.write(pending + "\n")
                pending = None
            match = re.match(r"^(\[\d+\.\d+\]\[rs\])(.*?)(sky-panel: event=.*)$", line)
            if not match:
                target.write(line + "\n")
                continue
            target.write(match.group(3) + "\n")
            if match.group(2):
                target.write(match.group(1) + match.group(2) + "\n")
            else:
                pending = match.group(1)
    if pending is not None:
        with open(target_path, "a", encoding="utf-8") as target:
            target.write(pending + "\n")


def analyse_flap(events, kill_ms, baseline):
    """events: [(ms, tag, class, output, areas)], areas like 'Virtual-0=47,Virtual-1=47'; baseline: the areas string before the kill.
    Returns gone_ms (first dock remove after the kill), released_ms (first event after the kill whose areas differ from the baseline),
    back_ms (first event with both outputs' docks added again and areas == baseline) - all relative to the kill - and
    flap_ms = back - released (how long the work area was not the panel's), docks_gap_ms = back - gone."""
    after = sorted(e for e in events if e[0] >= kill_ms)
    gone = next((e[0] for e in after if e[1] == "remove"), None)
    released = next((e[0] for e in after if e[4] != baseline), None)
    back = None
    if gone is not None:
        seen = set()
        for ms, tag, _cls, output, areas in after:
            if ms < gone:
                continue
            if tag == "add":
                seen.add(output)
            if len(seen) >= 2 and areas == baseline:
                back = ms
                break

    def rel(value):
        return None if value is None else round(value - kill_ms, 1)

    return {"gone_ms": rel(gone), "released_ms": rel(released), "back_ms": rel(back),
            "flap_ms": None if released is None or back is None else round(back - released, 1),
            "docks_gap_ms": None if gone is None or back is None else round(back - gone, 1)}


def parse_events(path):
    rows = []
    with open(path, encoding="utf-8", errors="replace") as source:
        for line in source:
            if "RUSTFLAP " not in line:
                continue
            fields = line.split("RUSTFLAP ", 1)[1].split()
            if len(fields) >= 5:
                rows.append((float(fields[0]), fields[1], fields[2], fields[3], fields[4]))
    return rows


def main(argv):
    if len(argv) == 4 and argv[0] == "serve":
        return serve(argv[1], argv[2], argv[3])
    if len(argv) >= 3 and argv[0] == "call":
        reply = call(argv[1], argv[2], argv[3:])
        print(json.dumps(reply))
        return 0 if reply.get("ok") else 1
    if len(argv) >= 3 and argv[0] == "ctl":
        reply = call(argv[1], "ctl", argv[2:])
        sys.stdout.write(reply.get("out", ""))
        sys.stderr.write(reply.get("err", "") or reply.get("error", ""))
        return reply.get("rc", 1)
    if len(argv) == 3 and argv[0] == "unmix":
        unmix(argv[1], argv[2])
        return 0
    if len(argv) == 4 and argv[0] == "flap":
        print(json.dumps(analyse_flap(parse_events(argv[1]), float(argv[2]), argv[3])))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
