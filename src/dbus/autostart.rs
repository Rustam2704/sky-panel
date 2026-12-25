//! The launcher's Autostart page, backed by the ordered favorites file.
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use zbus::blocking::Connection;

use crate::data::appdata::{Service as AppService, ServiceDb};
use crate::data::favorites::{self, Favorite};
use crate::data::strings::Strings;
use crate::log;

pub const NAME: &str = "org.sky.Autostart";
pub const PATH: &str = "/Autostart";
const IFACE: &str = "org.sky.Autostart";

#[derive(Clone)]
struct Paths {
    favorites: PathBuf,
    autostart: PathBuf,
}

impl Paths {
    fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            favorites: favorites::config_path(env),
            autostart: favorites::autostart_dir(env),
        }
    }
}

#[derive(Clone)]
struct Row {
    favorite: Favorite,
    service: Option<AppService>,
    autostart: bool,
}

/// File and application logic. No bus or process environment is needed by these operations.
struct Logic<'a> {
    paths: &'a Paths,
    db: &'a ServiceDb,
}

impl Logic<'_> {
    fn rows(&self) -> io::Result<Vec<Row>> {
        Ok(favorites::read(&self.paths.favorites)?
            .into_iter()
            .map(|favorite| {
                let service = favorites::service_for(&favorite, self.db).cloned();
                let autostart = service
                    .as_ref()
                    .is_some_and(|s| favorites::autostart_on(&self.paths.autostart, s));
                Row {
                    favorite,
                    service,
                    autostart,
                }
            })
            .collect())
    }

    fn candidates(&self, query: &str) -> io::Result<Vec<AppService>> {
        let rows = self.rows()?;
        let query = query.to_lowercase();
        let mut found: Vec<_> = self
            .db
            .services()
            .iter()
            .filter(|s| {
                !s.no_display
                    && !s.name.is_empty()
                    && s.name.to_lowercase().contains(&query)
                    && !rows.iter().any(|r| {
                        r.service
                            .as_ref()
                            .is_some_and(|found| found.menu_id == s.menu_id)
                    })
            })
            .cloned()
            .collect();
        found.sort_by_key(|s| s.name.to_lowercase());
        Ok(found)
    }

    /// The row whose id (its section name in favorites.conf) is `id`, as the file is now. An id that is gone, or that a hand-edited
    /// file gives to several rows, is an error: no other row is taken in its place.
    fn row(&self, id: &str) -> io::Result<Row> {
        let mut found = self.rows()?.into_iter().filter(|r| r.favorite.section == id);
        match (found.next(), found.next()) {
            (Some(row), None) => Ok(row),
            (None, _) => Err(io::Error::new(io::ErrorKind::NotFound, "Row no longer exists")),
            (Some(_), Some(_)) => Err(invalid("Row id is ambiguous")),
        }
    }

    fn set_at_login(&self, id: &str, on: bool) -> io::Result<()> {
        let row = self.row(id)?;
        let service = row
            .service
            .ok_or_else(|| invalid("Application is not installed"))?;
        write(
            "autostart-failed",
            favorites::set_autostart(&self.paths.autostart, &service, on),
        )
    }

    fn set_desktop(&self, id: &str, desktop: u32, desktops: u32) -> io::Result<()> {
        self.row(id)?;
        if desktop > desktops {
            return Err(invalid("Desktop out of range"));
        }
        write(
            "workspace-failed",
            favorites::set_workspace(&self.paths.favorites, id, desktop),
        )
    }

    fn remove(&self, id: &str) -> io::Result<()> {
        let row = self.row(id)?;
        let menu_id = row.service.as_ref().map(|s| s.menu_id.clone()).or_else(|| {
            row.favorite
                .desktop
                .as_ref()
                .map(|desktop| format!("{desktop}.desktop"))
        });
        if let Some(menu_id) = menu_id {
            write(
                "autostart-remove-failed",
                favorites::remove_managed_autostart(&self.paths.autostart, &menu_id),
            )?;
        }
        write(
            "remove-failed",
            favorites::remove(&self.paths.favorites, id),
        )
    }

    fn add(&self, menu_id: &str) -> io::Result<()> {
        let service = self
            .candidates("")?
            .into_iter()
            .find(|s| s.menu_id == menu_id)
            .ok_or_else(|| invalid("Application is unavailable or already added"))?;
        write(
            "add-failed",
            favorites::add(&self.paths.favorites, &service),
        )
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn write(state: &'static str, result: io::Result<()>) -> io::Result<()> {
    if let Err(e) = &result {
        log::warn("autostart", &[("state", state), ("error", &e.to_string())]);
    }
    result
}

fn row_json(row: &Row) -> Value {
    let service = row.service.as_ref();
    json!({
        "id": row.favorite.section,
        "name": service.map_or(row.favorite.section.as_str(), |s| s.name.as_str()),
        "icon": service.map_or("", |s| s.icon.as_str()),
        "menu_id": service.map_or("", |s| s.menu_id.as_str()),
        "at_login": row.autostart,
        "can_autostart": service.is_some(),
        "desktop": row.favorite.workspace,
    })
}

fn state(logic: &Logic<'_>, strings: &Strings, desktops: u32) -> io::Result<String> {
    let rows = logic.rows()?.iter().map(row_json).collect::<Vec<_>>();
    Ok(json!({
        "labels": {
            "title": strings.t("menu.autostart.title"),
            "add_title": strings.t("menu.autostart.add_title"),
            "at_login": strings.t("menu.autostart.at_login"),
            "desktop": strings.t("menu.autostart.desktop"),
            "search": strings.t("menu.autostart.search"),
            "add": strings.t("menu.autostart.add"),
            "any": strings.t("menu.autostart.any"),
            "hint": strings.t("menu.autostart.hint"),
            "launch": strings.t("menu.autostart.launch"),
            "missing": strings.t("menu.autostart.missing"),
            "remove": strings.t("menu.autostart.remove"),
        },
        "desktops": desktops.max(1),
        "rows": rows,
    })
    .to_string())
}

fn candidates_json(logic: &Logic<'_>, query: &str) -> io::Result<String> {
    Ok(Value::Array(
        logic
            .candidates(query)?
            .iter()
            .map(|s| {
                json!({
                    "name": s.name, "icon": s.icon, "menu_id": s.menu_id,
                })
            })
            .collect(),
    )
    .to_string())
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.sky.Autostart.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

type Env = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct Service {
    /// The served connection: it only emits `Changed`.
    conn: Connection,
    /// A second connection of the same worker for the KWin question; a blocking call on the served connection from inside its
    /// own method handler could not be answered.
    kwin: Option<Connection>,
    paths: Paths,
    env: Env,
}

impl Service {
    fn db(&self) -> ServiceDb {
        ServiceDb::from_env(&*self.env)
    }
    /// KWin's virtual desktop count; 1 when KWin does not answer.
    fn desktops(&self) -> u32 {
        self.kwin
            .as_ref()
            .and_then(|conn| {
                zbus::blocking::Proxy::new(
                    conn,
                    "org.kde.KWin",
                    "/VirtualDesktopManager",
                    "org.kde.KWin.VirtualDesktopManager",
                )
                .ok()
                .and_then(|proxy| proxy.get_property::<u32>("count").ok())
            })
            .unwrap_or(1)
            .max(1)
    }
    fn state(&self) -> Result<String, Error> {
        let db = self.db();
        state(
            &Logic {
                paths: &self.paths,
                db: &db,
            },
            &Strings::load(&*self.env),
            self.desktops(),
        )
        .map_err(Error::from)
    }
    fn mutate(&self, f: impl FnOnce(&Logic<'_>, u32) -> io::Result<()>) -> Result<String, Error> {
        let db = self.db();
        f(
            &Logic {
                paths: &self.paths,
                db: &db,
            },
            self.desktops(),
        )?;
        let new_state = self.state()?;
        self.conn
            .emit_signal(None::<&str>, PATH, IFACE, "Changed", &())?;
        Ok(new_state)
    }
}

#[zbus::interface(name = "org.sky.Autostart")]
impl Service {
    #[zbus(signal)]
    async fn changed(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    fn get(&self) -> Result<String, Error> {
        self.state()
    }
    fn candidates(&self, query: String) -> Result<String, Error> {
        let db = self.db();
        candidates_json(
            &Logic {
                paths: &self.paths,
                db: &db,
            },
            &query,
        )
        .map_err(Error::from)
    }
    /// Rows are addressed by the `id` the state carries per row (never by position); a row that is gone is a `Failed` error.
    fn set_at_login(&self, id: String, on: bool) -> Result<String, Error> {
        self.mutate(|logic, _| logic.set_at_login(&id, on))
    }
    fn set_desktop(&self, id: String, desktop: u32) -> Result<String, Error> {
        self.mutate(|logic, desktops| logic.set_desktop(&id, desktop, desktops))
    }
    fn remove(&self, id: String) -> Result<String, Error> {
        self.mutate(|logic, _| logic.remove(&id))
    }
    fn add(&self, menu_id: String) -> Result<String, Error> {
        self.mutate(|logic, _| logic.add(&menu_id))
    }
}

/// Flags with nothing set (`RequestNameFlags`' own `Default` is `AllowReplacement | ReplaceExisting | DoNotQueue`): `d ^ d`.
#[allow(clippy::eq_op)]
fn empty_of<F: Default + Copy + std::ops::BitXor<Output = F>>() -> F {
    let d = F::default();
    d ^ d
}

/// Serve the object, then take the name (objects first: a call that arrives the moment the name is ours finds its object).
fn serve(conn: &Connection, kwin: Option<Connection>, env: Env) -> zbus::Result<()> {
    let paths = Paths::from_env(&*env);
    conn.object_server().at(
        PATH,
        Service {
            conn: conn.clone(),
            kwin,
            paths,
            env,
        },
    )?;
    let reply = conn.request_name_with_flags(NAME, empty_of())?;
    log::info(
        "autostart-name",
        &[("name", NAME), ("reply", &format!("{reply:?}"))],
    );
    Ok(())
}

/// Start the service on its own thread and connections. The thread keeps them alive for the life of the process; the bus
/// wakes the connection's executor, so the thread itself only sleeps.
pub fn spawn() -> io::Result<()> {
    spawn_with(
        super::connect_session,
        Arc::new(|key| std::env::var(key).ok()),
    )
}

fn spawn_with(
    connect: impl Fn() -> zbus::Result<Connection> + Send + 'static,
    env: Env,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("autostart".into())
        .spawn(move || {
            let conn = match connect() {
                Ok(conn) => conn,
                Err(e) => {
                    log::warn(
                        "autostart",
                        &[("state", "connect-failed"), ("error", &e.to_string())],
                    );
                    return;
                }
            };
            if let Err(e) = serve(&conn, connect().ok(), env) {
                log::warn(
                    "autostart",
                    &[("state", "serve-failed"), ("error", &e.to_string())],
                );
                return;
            }
            loop {
                std::thread::park();
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests;
