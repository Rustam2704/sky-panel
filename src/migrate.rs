//! `sky-panel migrate` / `sky-panel rollback` (plan steps 5.6 + 5.7): the one-command switch from the Plasma panel to this panel and the
//! one-command way back. Subcommands of the same binary, no shell, no Python. Both print every step and its result, both take
//! `--dry-run` (print the steps, change nothing) and both are idempotent. They need nothing graphical: a systemd user manager and the
//! session bus are enough, so they work from a text console (`XDG_RUNTIME_DIR` defaults to `/run/user/<uid>`).
//!
//! # What migrate does, in this order (the order is the point: there is never a moment without a top zone)
//! 1. refuse unless `sky-panel.service` is loaded and its `ExecStart` program exists (what systemd would run);
//! 2. back up `plasma-org.kde.plasma.desktop-appletsrc`, `plasmashellrc`, `sky-desktop/panel.json`, `sky-desktop/launchers.json` into
//!    `<state>/panel-migrate/<UTC stamp>/` (a missing file is recorded as missing) and write `<state>/panel-migrate/state`
//!    (`status=active`, `backup=<dir>`). A second migrate while `status=active` keeps the first backup: the files are no longer the
//!    original ones;
//! 3. write the backend switch `~/.config/sky-desktop/panel-backend` = `rust` (read by the components of the stop list at their start);
//! 4. restart what reads the switch (the stop list `panel-flip-stop-list.txt`, rows `restart-unit` / `reload-kwin`);
//! 5. `systemctl --user start sky-panel.service`: the unit is `Type=notify`, the panel sends `READY=1` ([`crate::notify`]) when its
//!    panel is on screen on every output it has (a real size and a first committed frame; no output at all counts as ready), so the start job ends exactly when the zone is in force (an event, no sleep);
//! 6. only now remove the Sky panel containments from plasmashell (scripting D-Bus `org.kde.PlasmaShell.evaluateScript`, the same
//!    interface the launcher host uses; the filter is `sky-panel.js:178-180`) and put the launcher host (stock kickoff) into the desktop
//!    containment of every output with the text of [`crate::dbus::plasmashell::ENSURE_KICKOFF_JS`] (no second copy);
//! 7. stop and disable the `stop-unit` rows of the list; 8. enable `sky-panel.service` (it was started in 5, so no restart).
//!
//! A failing step stops the run, prints what was done and tells the user to run `sky-panel rollback`.
//!
//! # What rollback does
//! switch `plasma`; stop and disable `sky-panel.service`; restore the four files from the recorded backup with plasmashell stopped around
//! the restore (`systemctl --user stop plasma-plasmashell.service`, copy, `start`; the repo's own rule is
//! `tools/restart-map.txt:120`: plasmashell is restarted through its unit, never `plasmashell --replace`, and plasmashell writes
//! `appletsrc` itself while it runs and at its exit, so a restore under a running plasmashell would be overwritten); then, in reverse order
//! of the list, `enable --now` the stopped units and restart the switch readers. The restored files are byte-equal to the backup at the moment
//! of the restore (plasmashell rewrites `plasmashellrc` itself at its start: it drops `[PlasmaViews]` entries of panels that do not exist); the backup
//! is used once: a second rollback does not restore it again over later changes.
//!
//! Seams (the bench has no access to the live manager and no kwin of its own to reload): `SKY_PANEL_SYSTEMCTL` replaces the `systemctl`
//! program, `SKY_PANEL_RELOAD_KWIN` the command of a `reload-kwin` row, `SKY_DESKTOP_SHARE` / `XDG_DATA_HOME` say where the stop list is,
//! `XDG_CONFIG_HOME` / `XDG_STATE_HOME` where the files and the backups are.

use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dbus::plasmashell::{self, Status as KickoffStatus};

pub const UNIT: &str = "sky-panel.service";
/// The repo restarts plasmashell through this unit (`tools/restart-map.txt:120`).
pub const PLASMASHELL_UNIT: &str = "plasma-plasmashell.service";
/// Relative to the config dir (`~/.config`): what plasmashell and the Sky tools keep their panel in.
pub const FILES: [&str; 4] =
    ["plasma-org.kde.plasma.desktop-appletsrc", "plasmashellrc", "sky-desktop/panel.json", "sky-desktop/launchers.json"];
const SWITCH: &str = "sky-desktop/panel-backend";
const STOP_LIST: &str = "panel-flip-stop-list.txt";

// ---------------------------------------------------------------------------------------------------------------------
// pure parts
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Plasma,
    Rust,
}

impl Backend {
    pub fn word(self) -> &'static str {
        match self {
            Backend::Plasma => "plasma",
            Backend::Rust => "rust",
        }
    }
}

/// What the switch file says: the first word `rust` is rust, everything else (absent, empty, `Rust`, `# rust`) is plasma. The same rule
/// as the three Python readers (`tests/test_panel_backend.py`).
pub fn parse_backend(text: &str) -> Backend {
    if text.split_whitespace().next() == Some("rust") { Backend::Rust } else { Backend::Plasma }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    StopUnit,
    RestartUnit,
    ReloadKwin,
    NoRestart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub action: RowAction,
    pub target: String,
    pub why: String,
}

/// `panel-flip-stop-list.txt`: TAB columns `action scope target declared-in why`, `#` comments (the file documents itself). Only the
/// scope `user` exists; anything else, an unknown action or a short row is an error naming the line.
pub fn parse_stop_list(text: &str) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            return Err(format!("stop list line {}: expected 5 tab-separated columns, got {}", n + 1, cols.len()));
        }
        let action = match cols[0] {
            "stop-unit" => RowAction::StopUnit,
            "restart-unit" => RowAction::RestartUnit,
            "reload-kwin" => RowAction::ReloadKwin,
            "no-restart" => RowAction::NoRestart,
            other => return Err(format!("stop list line {}: unknown action {other:?}", n + 1)),
        };
        if cols[1] != "user" {
            return Err(format!("stop list line {}: scope {:?} is not supported (only user)", n + 1, cols[1]));
        }
        rows.push(Row { action, target: cols[2].to_string(), why: cols[4].to_string() });
    }
    Ok(rows)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitOp {
    Start,
    Restart,
    DisableNow,
    EnableNow,
    Enable,
}

impl UnitOp {
    fn words(self) -> &'static [&'static str] {
        match self {
            UnitOp::Start => &["start"],
            UnitOp::Restart => &["restart"],
            UnitOp::DisableNow => &["disable", "--now"],
            UnitOp::EnableNow => &["enable", "--now"],
            UnitOp::Enable => &["enable"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    CheckInstalled,
    Backup,
    WriteSwitch(Backend),
    /// `optional`: a unit that is not installed is skipped (the stop list names units that other hosts may not have)
    Unit { op: UnitOp, unit: String, optional: bool },
    ReloadKwin(String),
    Note(String),
    RemovePlasmaPanels,
    EnsureKickoffHosts,
    RestoreConfig,
    MarkRolledBack,
}

impl Step {
    pub fn describe(&self) -> String {
        match self {
            Step::CheckInstalled => format!("check that {UNIT} is installed and its program exists"),
            Step::Backup => "back up appletsrc, plasmashellrc, panel.json, launchers.json".to_string(),
            Step::WriteSwitch(b) => format!("write the backend switch `{}`", b.word()),
            Step::Unit { op, unit, .. } => format!("systemctl --user {} {unit}", op.words().join(" ")),
            Step::ReloadKwin(cmd) => format!("run {cmd} (reloads the KWin script helper that reads the switch)"),
            Step::Note(text) => format!("nothing to restart: {text}"),
            Step::RemovePlasmaPanels => "remove the Sky panel containments from plasmashell".to_string(),
            Step::EnsureKickoffHosts => "put the launcher host (kickoff) into the desktop containment of every output".to_string(),
            Step::RestoreConfig => format!("restore the four files from the backup (plasmashell stopped around it: {PLASMASHELL_UNIT})"),
            Step::MarkRolledBack => "record that the migration is rolled back".to_string(),
        }
    }
}

fn unit_step(op: UnitOp, unit: &str, optional: bool) -> Step {
    Step::Unit { op, unit: unit.to_string(), optional }
}

/// The steps of `migrate`, in the order they run (see the module doc for why).
pub fn plan_migrate(rows: &[Row]) -> Vec<Step> {
    let mut plan = vec![Step::CheckInstalled, Step::Backup, Step::WriteSwitch(Backend::Rust)];
    for row in rows {
        match row.action {
            RowAction::RestartUnit => plan.push(unit_step(UnitOp::Restart, &row.target, true)),
            RowAction::ReloadKwin => plan.push(Step::ReloadKwin(row.target.clone())),
            RowAction::NoRestart => plan.push(Step::Note(format!("{} ({})", row.target, row.why))),
            RowAction::StopUnit => {}
        }
    }
    plan.push(unit_step(UnitOp::Start, UNIT, false));
    plan.push(Step::RemovePlasmaPanels);
    plan.push(Step::EnsureKickoffHosts);
    for row in rows.iter().filter(|r| r.action == RowAction::StopUnit) {
        plan.push(unit_step(UnitOp::DisableNow, &row.target, true));
    }
    plan.push(unit_step(UnitOp::Enable, UNIT, false));
    plan
}

/// The steps of `rollback`: the stop list walked backwards (its own header says so).
pub fn plan_rollback(rows: &[Row]) -> Vec<Step> {
    let mut plan = vec![Step::WriteSwitch(Backend::Plasma), unit_step(UnitOp::DisableNow, UNIT, false), Step::RestoreConfig];
    for row in rows.iter().rev() {
        match row.action {
            RowAction::StopUnit => plan.push(unit_step(UnitOp::EnableNow, &row.target, true)),
            RowAction::RestartUnit => plan.push(unit_step(UnitOp::Restart, &row.target, true)),
            RowAction::ReloadKwin => plan.push(Step::ReloadKwin(row.target.clone())),
            RowAction::NoRestart => plan.push(Step::Note(format!("{} ({})", row.target, row.why))),
        }
    }
    plan.push(Step::MarkRolledBack);
    plan
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// a backup exists and the migration has begun (it may have stopped half way: rollback is the way back)
    Active,
    RolledBack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub status: Status,
    pub backup: PathBuf,
}

impl State {
    pub fn render(&self) -> String {
        let status = match self.status {
            Status::Active => "active",
            Status::RolledBack => "rolled-back",
        };
        format!("status={status}\nbackup={}\n", self.backup.display())
    }

    pub fn parse(text: &str) -> Option<State> {
        let (mut status, mut backup) = (None, None);
        for line in text.lines() {
            match line.split_once('=') {
                Some(("status", "active")) => status = Some(Status::Active),
                Some(("status", "rolled-back")) => status = Some(Status::RolledBack),
                Some(("backup", path)) if !path.is_empty() => backup = Some(PathBuf::from(path)),
                _ => {}
            }
        }
        Some(State { status: status?, backup: backup? })
    }
}

/// `YYYYMMDDTHHMMSSZ` (UTC) of a Unix time: the directory name of a backup. Sorts by time, has no character a shell minds.
pub fn backup_name(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let rest = epoch_secs % 86_400;
    // days since 1970-01-01 -> civil date (Howard Hinnant's civil_from_days)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The program of `systemctl show -p ExecStart --value`: `{ path=/x/y ; argv[]=/x/y ; ... }`.
pub fn parse_exec_path(show: &str) -> Option<&str> {
    let after = show.split_once("path=")?.1;
    let end = after.find(" ;").unwrap_or(after.len());
    let path = after[..end].trim();
    if path.is_empty() { None } else { Some(path) }
}

/// The connectors of `kscreen-doctor -j` that are enabled and connected (what `sky-panel-apply` passes to `sky-panel.js` as skyScreens).
pub fn connectors(kscreen_json: &str) -> Result<Vec<String>, String> {
    let value: serde_json::Value = serde_json::from_str(kscreen_json).map_err(|e| format!("kscreen-doctor -j: {e}"))?;
    let outputs = value.get("outputs").and_then(|o| o.as_array()).ok_or("kscreen-doctor -j: no outputs array")?;
    Ok(outputs
        .iter()
        .filter(|o| o.get("enabled").and_then(|v| v.as_bool()) == Some(true) && o.get("connected").and_then(|v| v.as_bool()) == Some(true))
        .filter_map(|o| o.get("name").and_then(|n| n.as_str()).map(str::to_string))
        .collect())
}

/// The Sky panels, with the filter of `sky-panel.js:178-180` (a top panel carrying a Sky role/connector or a Sky indicator/dock widget).
const SKY_PANELS_JS: &str = r#"
const skyPanels = panels().filter(p => p.location === "top" &&
    (String(p.readConfig("skyRole", "")) !== "" || String(p.readConfig("skyConnector", "")) !== "" ||
     p.widgets("org.sky.panel.indicator").length > 0 || p.widgets("org.sky.panel.dock").length > 0));
"#;

pub fn remove_panels_script() -> String {
    format!("{SKY_PANELS_JS}\nconst ids = skyPanels.map(p => p.id);\nskyPanels.forEach(p => p.remove());\nprint(\"removed \" + ids.length + \" \" + ids.join(\",\"));\n")
}

// ---------------------------------------------------------------------------------------------------------------------
// the world
// ---------------------------------------------------------------------------------------------------------------------

/// Where things are, from the environment.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub state_dir: PathBuf,
    pub share: PathBuf,
}

impl Paths {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Paths {
        let home = env("HOME").unwrap_or_default();
        let pick = |key: &str, fallback: String| PathBuf::from(env(key).filter(|v| !v.is_empty()).unwrap_or(fallback));
        let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
            Some(s) => PathBuf::from(s),
            None => pick("XDG_DATA_HOME", format!("{home}/.local/share")).join("sky-desktop"),
        };
        Paths {
            config: pick("XDG_CONFIG_HOME", format!("{home}/.config")),
            state_dir: pick("XDG_STATE_HOME", format!("{home}/.local/state")).join("sky-desktop/panel-migrate"),
            share,
        }
    }

    fn state_file(&self) -> PathBuf {
        self.state_dir.join("state")
    }

    fn switch_file(&self) -> PathBuf {
        self.config.join(SWITCH)
    }

    fn stop_list(&self) -> PathBuf {
        self.share.join(STOP_LIST)
    }
}

enum Done {
    Did(String),
    Skipped(String),
}

type StepResult = Result<Done, String>;

struct Run {
    paths: Paths,
    systemctl: OsString,
    reload_kwin: Option<OsString>,
    runtime_dir: String,
}

/// Write `bytes` to `path` through a temporary file in the same directory and a rename (never a half-written switch or config).
fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| format!("{}: no parent directory", path.display()))?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!(".{}.tmp{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        if let Some(mode) = mode {
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

impl Run {
    fn command(&self, program: &OsString) -> Command {
        let mut c = Command::new(program);
        c.env("XDG_RUNTIME_DIR", &self.runtime_dir);
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            c.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", self.runtime_dir));
        }
        c
    }

    /// `systemctl --user <args>`: (success, stdout, stderr).
    fn systemctl(&self, args: &[&str]) -> Result<(bool, String, String), String> {
        let out = self
            .command(&self.systemctl)
            .arg("--user")
            .args(args)
            .output()
            .map_err(|e| format!("{}: {e}", self.systemctl.to_string_lossy()))?;
        Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string(), String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }

    fn systemctl_ok(&self, args: &[&str]) -> Result<String, String> {
        let (ok, out, err) = self.systemctl(args)?;
        if ok { Ok(out) } else { Err(format!("systemctl --user {} failed: {}", args.join(" "), if err.is_empty() { out } else { err })) }
    }

    fn show(&self, unit: &str, property: &str) -> Result<String, String> {
        self.systemctl_ok(&["show", unit, "-p", property, "--value"])
    }

    fn loaded(&self, unit: &str) -> Result<bool, String> {
        Ok(self.show(unit, "LoadState")? == "loaded")
    }

    fn evaluate(&self, script: &str) -> Result<String, String> {
        let conn = crate::dbus::connect_session().map_err(|e| format!("session bus: {e}"))?;
        let reply = conn
            .call_method(Some(plasmashell::SERVICE), plasmashell::PATH, Some(plasmashell::IFACE), "evaluateScript", &(script,))
            .map_err(|e| format!("plasmashell evaluateScript: {e}"))?;
        reply.body().deserialize::<String>().map_err(|e| e.to_string())
    }

    fn check_installed(&self) -> StepResult {
        if !self.loaded(UNIT)? {
            return Err(format!("{UNIT} is not installed (systemctl --user: not loaded); install first: see `make sky-panel` and `make apply`"));
        }
        let exec = self.show(UNIT, "ExecStart")?;
        let path = parse_exec_path(&exec).ok_or_else(|| format!("{UNIT}: cannot read ExecStart from {exec:?}"))?;
        let meta = fs::metadata(path).map_err(|e| format!("{UNIT} runs {path}, which is not installed: {e}"))?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            return Err(format!("{UNIT} runs {path}, which is not an executable file"));
        }
        Ok(Done::Did(format!("{UNIT} loaded, program {path}")))
    }

    fn read_state(&self) -> Result<Option<State>, String> {
        Ok(read_optional(&self.paths.state_file())?.and_then(|b| State::parse(&String::from_utf8_lossy(&b))))
    }

    fn backup(&self) -> StepResult {
        if let Some(State { status: Status::Active, backup }) = self.read_state()? {
            return Ok(Done::Skipped(format!("a backup of the original files exists already ({}); kept, the files are not the original ones any more", backup.display())));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
        let base = backup_name(now);
        let mut dir = self.paths.state_dir.join(&base);
        let mut n = 1;
        while dir.exists() {
            n += 1;
            dir = self.paths.state_dir.join(format!("{base}-{n}"));
        }
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut manifest = String::new();
        for rel in FILES {
            let src = self.paths.config.join(rel);
            let name = rel.rsplit('/').next().unwrap_or(rel);
            match read_optional(&src)? {
                Some(bytes) => {
                    write_atomic(&dir.join(name), &bytes, None)?;
                    manifest.push_str(&format!("present\t{rel}\n"));
                }
                None => manifest.push_str(&format!("absent\t{rel}\n")),
            }
        }
        write_atomic(&dir.join("manifest.tsv"), manifest.as_bytes(), None)?;
        write_atomic(&self.paths.state_file(), State { status: Status::Active, backup: dir.clone() }.render().as_bytes(), None)?;
        Ok(Done::Did(format!("backup in {}", dir.display())))
    }

    fn write_switch(&self, backend: Backend) -> StepResult {
        let path = self.paths.switch_file();
        let current = read_optional(&path)?.map(|b| parse_backend(&String::from_utf8_lossy(&b)));
        if current == Some(backend) {
            return Ok(Done::Skipped(format!("{} already says {}", path.display(), backend.word())));
        }
        write_atomic(&path, format!("{}\n", backend.word()).as_bytes(), None)?;
        Ok(Done::Did(format!("{} = {}", path.display(), backend.word())))
    }

    fn unit(&self, op: UnitOp, unit: &str, optional: bool) -> StepResult {
        if optional && !self.loaded(unit)? {
            return Ok(Done::Skipped(format!("{unit} is not installed here")));
        }
        let mut args: Vec<&str> = op.words().to_vec();
        args.push(unit);
        self.systemctl_ok(&args)?;
        Ok(Done::Did(format!("{unit}: {}", op.words().join(" "))))
    }

    fn reload_kwin(&self, target: &str) -> StepResult {
        let program = self.reload_kwin.clone().unwrap_or_else(|| OsString::from(target));
        let out = self.command(&program).output().map_err(|e| format!("{}: {e}", program.to_string_lossy()))?;
        if !out.status.success() {
            return Err(format!("{} failed: {}", program.to_string_lossy(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(Done::Did(String::from_utf8_lossy(&out.stdout).trim().to_string()))
    }

    fn remove_plasma_panels(&self) -> StepResult {
        let reply = self.evaluate(&remove_panels_script())?;
        Ok(Done::Did(reply.trim().to_string()))
    }

    fn ensure_kickoff_hosts(&self) -> StepResult {
        let out = self.command(&OsString::from("kscreen-doctor")).arg("-j").output().map_err(|e| format!("kscreen-doctor: {e}"))?;
        if !out.status.success() {
            return Err(format!("kscreen-doctor -j failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let names = connectors(&String::from_utf8_lossy(&out.stdout))?;
        if names.is_empty() {
            return Err("kscreen-doctor -j lists no enabled, connected output".to_string());
        }
        let config = plasmashell::Config::from_env(&|k| std::env::var(k).ok());
        let mut seen = Vec::new();
        for name in &names {
            let reply = self.evaluate(&plasmashell::ensure_kickoff_script(name, &config.icon, true))?;
            let outcome = plasmashell::parse_outcome(&reply).ok_or_else(|| format!("{name}: unexpected reply {reply:?}"))?;
            match outcome.status {
                KickoffStatus::Added | KickoffStatus::Present => seen.push(format!("{name}={}", outcome.status.as_str())),
                bad => return Err(format!("{name}: plasmashell answered {} (no launcher host was made)", bad.as_str())),
            }
        }
        Ok(Done::Did(seen.join(" ")))
    }

    fn restore_config(&self) -> StepResult {
        let backup = match self.read_state()? {
            None => return Ok(Done::Skipped("no backup recorded (migrate never ran here): the files are left as they are".to_string())),
            // the backup was consumed: later changes of the files are the user's (or plasmashell's own rewrite at its start), not to be undone
            Some(State { status: Status::RolledBack, backup }) => {
                return Ok(Done::Skipped(format!("the backup {} was restored by an earlier rollback; the files are left as they are (a new `sky-panel migrate` takes a new backup)", backup.display())));
            }
            Some(State { backup, .. }) => backup,
        };
        let manifest = fs::read_to_string(backup.join("manifest.tsv")).map_err(|e| format!("{}: {e}", backup.join("manifest.tsv").display()))?;
        let mut wanted: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
        for line in manifest.lines() {
            let Some((kind, rel)) = line.split_once('\t') else { continue };
            let target = self.paths.config.join(rel);
            let name = rel.rsplit('/').next().unwrap_or(rel);
            match kind {
                "present" => wanted.push((target, Some(fs::read(backup.join(name)).map_err(|e| format!("{}: {e}", backup.join(name).display()))?))),
                "absent" => wanted.push((target, None)),
                other => return Err(format!("manifest line {line:?}: unknown kind {other}")),
            }
        }
        let mut differing = Vec::new();
        for (target, bytes) in &wanted {
            if read_optional(target)? != *bytes {
                differing.push((target, bytes));
            }
        }
        if differing.is_empty() {
            return Ok(Done::Skipped(format!("the files equal the backup {} already", backup.display())));
        }
        self.systemctl_ok(&["stop", PLASMASHELL_UNIT])?;
        for (target, bytes) in &differing {
            match bytes {
                Some(b) => write_atomic(target, b, None)?,
                None => fs::remove_file(target).map_err(|e| format!("{}: {e}", target.display()))?,
            }
        }
        self.systemctl_ok(&["start", PLASMASHELL_UNIT])?;
        Ok(Done::Did(format!("{} file(s) restored from {}, plasmashell stopped and started around it", differing.len(), backup.display())))
    }

    fn mark_rolled_back(&self) -> StepResult {
        match self.read_state()? {
            Some(State { status: Status::Active, backup }) => {
                write_atomic(&self.paths.state_file(), State { status: Status::RolledBack, backup }.render().as_bytes(), None)?;
                Ok(Done::Did("state: rolled-back".to_string()))
            }
            _ => Ok(Done::Skipped("nothing was recorded as active".to_string())),
        }
    }

    fn execute(&self, step: &Step) -> StepResult {
        match step {
            Step::CheckInstalled => self.check_installed(),
            Step::Backup => self.backup(),
            Step::WriteSwitch(b) => self.write_switch(*b),
            Step::Unit { op, unit, optional } => self.unit(*op, unit, *optional),
            Step::ReloadKwin(target) => self.reload_kwin(target),
            Step::Note(text) => Ok(Done::Skipped(text.clone())),
            Step::RemovePlasmaPanels => self.remove_plasma_panels(),
            Step::EnsureKickoffHosts => self.ensure_kickoff_hosts(),
            Step::RestoreConfig => self.restore_config(),
            Step::MarkRolledBack => self.mark_rolled_back(),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the commands
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Migrate,
    Rollback,
}

fn usage(mode: Mode) -> String {
    let name = if mode == Mode::Migrate { "migrate" } else { "rollback" };
    format!("usage: sky-panel {name} [--dry-run]\n  --dry-run  print the steps, change nothing\n")
}

fn uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0)
}

/// Entry point of `sky-panel migrate` / `sky-panel rollback`; `args` are the words after the subcommand. Exit code: 0 done, 1 a step failed,
/// 2 usage.
pub fn main(args: &[String], mode: Mode) -> i32 {
    let mut dry_run = false;
    for a in args {
        match a.as_str() {
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                print!("{}", usage(mode));
                return 0;
            }
            other => {
                eprint!("sky-panel: unknown argument {other:?}\n{}", usage(mode));
                return 2;
            }
        }
    }
    let env = |k: &str| std::env::var(k).ok();
    let paths = Paths::from_env(&env);
    let runtime_dir = env("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).unwrap_or_else(|| format!("/run/user/{}", uid()));
    let run = Run {
        paths,
        systemctl: std::env::var_os("SKY_PANEL_SYSTEMCTL").filter(|v| !v.is_empty()).unwrap_or_else(|| OsString::from("systemctl")),
        reload_kwin: std::env::var_os("SKY_PANEL_RELOAD_KWIN").filter(|v| !v.is_empty()),
        runtime_dir,
    };
    let list_path = run.paths.stop_list();
    let rows = match fs::read_to_string(&list_path).map_err(|e| format!("{}: {e}", list_path.display())).and_then(|t| parse_stop_list(&t)) {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("sky-panel: the stop list is not usable ({e}); `make apply` installs it");
            return 1;
        }
    };
    let plan = if mode == Mode::Migrate { plan_migrate(&rows) } else { plan_rollback(&rows) };
    let label = if mode == Mode::Migrate { "migrate" } else { "rollback" };
    println!("sky-panel {label}{}: {} steps (stop list {})", if dry_run { " --dry-run" } else { "" }, plan.len(), list_path.display());
    let mut done: Vec<String> = Vec::new();
    for (i, step) in plan.iter().enumerate() {
        let head = format!("[{}/{}] {}", i + 1, plan.len(), step.describe());
        // the read-only checks run in a dry run too; everything that changes something is only printed
        let read_only = matches!(step, Step::CheckInstalled);
        if dry_run && !read_only {
            println!("{head} ... (dry run: not done)");
            continue;
        }
        let _ = std::io::stdout().flush();
        match run.execute(step) {
            Ok(Done::Did(note)) => {
                println!("{head} ... ok: {note}");
                done.push(step.describe());
            }
            Ok(Done::Skipped(why)) => println!("{head} ... skipped: {why}"),
            Err(e) => {
                println!("{head} ... FAILED: {e}");
                eprintln!("sky-panel {label}: stopped at step {} of {}: {e}", i + 1, plan.len());
                println!("done before the failure: {}", if done.is_empty() { "nothing".to_string() } else { done.join("; ") });
                if mode == Mode::Migrate {
                    println!("run `sky-panel rollback` to return to the Plasma panel");
                } else {
                    println!("fix the cause and run `sky-panel rollback` again (every step can be repeated)");
                }
                return 1;
            }
        }
    }
    if mode == Mode::Migrate && !dry_run {
        println!("done: the Rust panel is running and enabled; to go back run `sky-panel rollback`");
    } else if !dry_run {
        println!("done: back on the Plasma panel");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "# comment\n\nstop-unit\tuser\tnetqd.service\tunits.txt\tdaemon\nstop-unit\tuser\tsysqd.service\tunits.txt\tdaemon\nrestart-unit\tuser\tsky-genmond.service\tunits.txt\treads the switch\nreload-kwin\tuser\tsky-windows-reload\t-\thelper\nno-restart\tuser\tsky-panel-order-sync\t-\tper run\n";

    #[test]
    fn backup_name_is_utc_and_sortable() {
        assert_eq!(backup_name(0), "19700101T000000Z");
        assert_eq!(backup_name(1_000_000_000), "20010909T014640Z");
        // leap day
        assert_eq!(backup_name(1_709_164_800), "20240229T000000Z");
        assert!(backup_name(1_800_000_000) > backup_name(1_700_000_000));
    }

    #[test]
    fn state_round_trips_and_rejects_half_a_file() {
        let s = State { status: Status::Active, backup: PathBuf::from("/x/y/20261105T101010Z") };
        assert_eq!(State::parse(&s.render()), Some(s));
        let r = State { status: Status::RolledBack, backup: PathBuf::from("/b") };
        assert_eq!(State::parse(&r.render()), Some(r));
        assert_eq!(State::parse("status=active\n"), None);
        assert_eq!(State::parse("backup=/b\n"), None);
        assert_eq!(State::parse("status=weird\nbackup=/b\n"), None);
        assert_eq!(State::parse(""), None);
    }

    #[test]
    fn switch_words_follow_the_three_python_readers() {
        for (text, want) in [("rust\n", Backend::Rust), ("rust extra", Backend::Rust), ("", Backend::Plasma), ("Rust", Backend::Plasma), ("rustic", Backend::Plasma), ("# rust", Backend::Plasma), ("plasma rust", Backend::Plasma), ("plasma\n", Backend::Plasma)] {
            assert_eq!(parse_backend(text), want, "{text:?}");
        }
    }

    #[test]
    fn the_stop_list_parses_and_bad_rows_name_their_line() {
        let rows = parse_stop_list(LIST).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0], Row { action: RowAction::StopUnit, target: "netqd.service".into(), why: "daemon".into() });
        assert_eq!(rows[3].action, RowAction::ReloadKwin);
        assert!(parse_stop_list("stop-unit\tuser\tx").unwrap_err().contains("line 1"));
        assert!(parse_stop_list("\n\nfly\tuser\tx\t-\twhy").unwrap_err().contains("line 3"));
        assert!(parse_stop_list("stop-unit\tsystem\tx\t-\twhy").unwrap_err().contains("scope"));
    }

    #[test]
    fn the_installed_stop_list_parses() {
        // the real file of the repo (skipped in a copy of rust/ alone)
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../desktop-hosts/spectre/share/sky-desktop/panel-flip-stop-list.txt");
        let Ok(text) = fs::read_to_string(path) else { return };
        let rows = parse_stop_list(&text).unwrap();
        assert!(rows.iter().any(|r| r.target == "sky-genmond.service" && r.action == RowAction::RestartUnit));
        assert!(rows.iter().filter(|r| r.action == RowAction::StopUnit).count() >= 7);
    }

    #[test]
    fn migrate_starts_the_panel_before_it_removes_plasma_panels_and_backs_up_first() {
        let plan = plan_migrate(&parse_stop_list(LIST).unwrap());
        let at = |s: &Step| plan.iter().position(|p| p == s).unwrap();
        let start = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::Start, unit, .. } if unit == UNIT)).unwrap();
        assert_eq!(plan[0], Step::CheckInstalled);
        assert!(at(&Step::Backup) < at(&Step::WriteSwitch(Backend::Rust)));
        assert!(at(&Step::WriteSwitch(Backend::Rust)) < start);
        assert!(start < at(&Step::RemovePlasmaPanels), "the zone must exist before the Plasma panels go");
        assert!(at(&Step::RemovePlasmaPanels) < at(&Step::EnsureKickoffHosts));
        // the readers are restarted after the switch is written and before the panel starts
        let genmond = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::Restart, unit, .. } if unit == "sky-genmond.service")).unwrap();
        assert!(at(&Step::WriteSwitch(Backend::Rust)) < genmond && genmond < start);
        // the stop list's stop rows come after the panel runs; enabling the unit is last
        let netqd = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::DisableNow, unit, .. } if unit == "netqd.service")).unwrap();
        assert!(at(&Step::EnsureKickoffHosts) < netqd);
        assert_eq!(plan.last(), Some(&Step::Unit { op: UnitOp::Enable, unit: UNIT.to_string(), optional: false }));
    }

    #[test]
    fn rollback_stops_the_panel_restores_then_undoes_the_list_backwards() {
        let plan = plan_rollback(&parse_stop_list(LIST).unwrap());
        assert_eq!(plan[0], Step::WriteSwitch(Backend::Plasma));
        assert_eq!(plan[1], Step::Unit { op: UnitOp::DisableNow, unit: UNIT.to_string(), optional: false });
        assert_eq!(plan[2], Step::RestoreConfig);
        assert_eq!(plan.last(), Some(&Step::MarkRolledBack));
        let sys = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::EnableNow, unit, .. } if unit == "sysqd.service")).unwrap();
        let net = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::EnableNow, unit, .. } if unit == "netqd.service")).unwrap();
        assert!(sys < net, "reverse of the list");
        let genmond = plan.iter().position(|s| matches!(s, Step::Unit { op: UnitOp::Restart, .. })).unwrap();
        assert!(genmond < sys, "the readers come back before the stopped units (reverse order)");
    }

    #[test]
    fn exec_path_comes_from_the_show_line() {
        let show = "{ path=/home/u/.local/bin/sky-panel ; argv[]=/home/u/.local/bin/sky-panel ; ignore_errors=no ; start_time=[n/a] }";
        assert_eq!(parse_exec_path(show), Some("/home/u/.local/bin/sky-panel"));
        assert_eq!(parse_exec_path("path=/bin/sh"), Some("/bin/sh"));
        assert_eq!(parse_exec_path(""), None);
        assert_eq!(parse_exec_path("{ path= ; argv[]= }"), None);
    }

    #[test]
    fn connectors_are_the_enabled_connected_outputs() {
        let json = r#"{"outputs":[{"name":"eDP-1","enabled":true,"connected":true},{"name":"DP-1","enabled":false,"connected":true},{"name":"HDMI-A-1","enabled":true,"connected":false},{"name":"DP-2","enabled":true,"connected":true}]}"#;
        assert_eq!(connectors(json).unwrap(), vec!["eDP-1".to_string(), "DP-2".to_string()]);
        assert!(connectors("{}").is_err());
        assert!(connectors("nope").is_err());
    }

    #[test]
    fn paths_follow_the_xdg_variables_and_fall_back_to_home() {
        let env = |k: &str| match k {
            "HOME" => Some("/h".to_string()),
            _ => None,
        };
        let p = Paths::from_env(&env);
        assert_eq!(p.config, PathBuf::from("/h/.config"));
        assert_eq!(p.state_dir, PathBuf::from("/h/.local/state/sky-desktop/panel-migrate"));
        assert_eq!(p.stop_list(), PathBuf::from("/h/.local/share/sky-desktop/panel-flip-stop-list.txt"));
        let env2 = |k: &str| match k {
            "HOME" => Some("/h".to_string()),
            "XDG_CONFIG_HOME" => Some("/c".to_string()),
            "SKY_DESKTOP_SHARE" => Some("/s".to_string()),
            _ => None,
        };
        let p = Paths::from_env(&env2);
        assert_eq!((p.config, p.share), (PathBuf::from("/c"), PathBuf::from("/s")));
    }

    #[test]
    fn the_remove_script_uses_the_sky_panel_js_filter() {
        let js = remove_panels_script();
        assert!(js.contains(r#"p.location === "top""#) && js.contains("skyConnector") && js.contains("org.sky.panel.dock"));
        assert!(js.contains("p.remove()"));
    }

    #[test]
    fn a_backup_restore_round_trip_is_byte_equal_and_a_second_backup_is_refused_while_active() {
        let root = std::env::temp_dir().join(format!("sky-panel-migrate-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let config = root.join("config");
        fs::create_dir_all(config.join("sky-desktop")).unwrap();
        fs::write(config.join(FILES[0]), b"[Containments][1]\nplugin=org.kde.panel\n\xff\x00binary").unwrap();
        fs::write(config.join(FILES[2]), b"{}").unwrap();
        let run = Run {
            paths: Paths { config: config.clone(), state_dir: root.join("state"), share: root.join("share") },
            systemctl: OsString::from("/bin/true"),
            reload_kwin: None,
            runtime_dir: root.display().to_string(),
        };
        assert!(matches!(run.backup().unwrap(), Done::Did(_)));
        let state = run.read_state().unwrap().unwrap();
        assert_eq!(state.status, Status::Active);
        let manifest = fs::read_to_string(state.backup.join("manifest.tsv")).unwrap();
        assert!(manifest.contains("present\tplasma-org.kde.plasma.desktop-appletsrc") && manifest.contains("absent\tplasmashellrc"));
        // the files change (migration), a second backup must keep the first
        fs::write(config.join(FILES[0]), b"changed").unwrap();
        assert!(matches!(run.backup().unwrap(), Done::Skipped(_)));
        assert_eq!(run.read_state().unwrap().unwrap(), state);
        // restore (systemctl is /bin/true): bytes equal, the file that was absent is gone again
        fs::write(config.join(FILES[1]), b"new").unwrap();
        assert!(matches!(run.restore_config().unwrap(), Done::Did(_)));
        assert_eq!(fs::read(config.join(FILES[0])).unwrap(), b"[Containments][1]\nplugin=org.kde.panel\n\xff\x00binary");
        assert!(!config.join(FILES[1]).exists());
        assert!(matches!(run.restore_config().unwrap(), Done::Skipped(_)), "idempotent: equal files need no plasmashell restart");
        assert!(matches!(run.mark_rolled_back().unwrap(), Done::Did(_)));
        assert!(matches!(run.mark_rolled_back().unwrap(), Done::Skipped(_)));
        // a consumed backup is never restored again over later changes
        fs::write(config.join(FILES[0]), b"edited later").unwrap();
        assert!(matches!(run.restore_config().unwrap(), Done::Skipped(_)));
        assert_eq!(fs::read(config.join(FILES[0])).unwrap(), b"edited later");
        // after a rollback the next migrate takes a fresh backup
        assert!(matches!(run.backup().unwrap(), Done::Did(_)));
        let _ = fs::remove_dir_all(&root);
    }
}
