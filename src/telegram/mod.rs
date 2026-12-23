//! Account login, one-shot unread scan, and the live panel badge.

pub mod count;
mod book;
pub mod live;
mod scan;
mod session;
mod wake;

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use grammers_client::{Client, SignInError};
use grammers_mtsender::SenderPool;

use self::count::{Folder, Kind};
use self::session::FileSession;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct ApiKey { id: i32, hash: String }

fn base_dir(variable: &str, fallback: &str) -> PathBuf {
    env::var_os(variable).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
        let home = env::var_os("HOME").unwrap_or_default();
        PathBuf::from(home).join(fallback)
    })
}

fn api_path() -> PathBuf { base_dir("XDG_CONFIG_HOME", ".config").join("sky-desktop/telegram-api") }
fn session_path() -> PathBuf { base_dir("XDG_DATA_HOME", ".local/share").join("sky-panel/telegram.session") }

fn parse_api_key(text: &str) -> std::result::Result<ApiKey, &'static str> {
    let mut lines = text.lines();
    let id = lines.next().ok_or("missing API ID")?.trim().parse::<i32>().map_err(|_| "API ID must be a 32-bit integer")?;
    if id <= 0 { return Err("API ID must be positive"); }
    let hash = lines.next().ok_or("missing API hash")?.trim();
    if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("API hash must be 32 hexadecimal characters"); }
    if lines.any(|line| !line.trim().is_empty()) { return Err("expected only two lines"); }
    Ok(ApiKey { id, hash: hash.to_owned() })
}

fn read_api_key(path: &Path) -> Result<ApiKey> {
    let text = fs::read_to_string(path).map_err(|_| format!("{}: missing or unreadable Telegram API key; create it with line 1 api_id and line 2 api_hash from my.telegram.org → API development tools", path.display()))?;
    parse_api_key(&text).map_err(|reason| format!("{}: {reason}; create it with line 1 api_id and line 2 api_hash from my.telegram.org → API development tools", path.display()).into())
}

fn prompt(label: &str, secret: bool) -> io::Result<String> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(label.as_bytes())?;
    stdout.flush()?;
    struct EchoGuard(Option<libc::termios>);
    impl Drop for EchoGuard {
        fn drop(&mut self) {
            if let Some(old) = &self.0 {
                // SAFETY: stdin is this process's terminal and old came from tcgetattr on it.
                unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, old); }
                println!();
            }
        }
    }
    let mut guard = EchoGuard(None);
    if secret {
        // SAFETY: the termios pointer is valid and refers to a local initialized value.
        let mut termios = unsafe { std::mem::zeroed::<libc::termios>() };
        // SAFETY: stdin is a valid file descriptor; tcgetattr writes the termios value.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } == 0 {
            let old = termios;
            termios.c_lflag &= !libc::ECHO;
            // SAFETY: both the fd and termios pointer are valid for this call.
            if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) } == 0 { guard.0 = Some(old); }
        }
        if guard.0.is_none() { eprintln!("Warning: password input is visible on this terminal."); }
    }
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    drop(guard);
    Ok(value.trim().to_owned())
}

async fn ask(label: &'static str, secret: bool) -> Result<String> {
    Ok(tokio::task::spawn_blocking(move || prompt(label, secret)).await??)
}

fn display_name(user: &grammers_client::peer::User) -> String {
    [user.first_name(), user.last_name()].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

async fn login(client: &Client, hash: &str) -> Result<()> {
    if client.is_authorized().await? { println!("Telegram is already authorized."); return Ok(()); }
    let phone = ask("Phone (international format): ", false).await?;
    let token = client.request_login_code(&phone, hash).await?;
    for attempt in 0..3 {
        let code = ask("Login code: ", false).await?;
        match client.sign_in(&token, &code).await {
            Ok(user) => { println!("Signed in as {}.", display_name(&user)); return Ok(()); }
            Err(SignInError::InvalidCode) if attempt < 2 => eprintln!("Invalid code; try again."),
            Err(SignInError::InvalidCode) => return Err("invalid code after three tries".into()),
            Err(SignInError::SignUpRequired) => return Err("create the account in the official app".into()),
            Err(SignInError::PasswordRequired(mut password_token)) => {
                for _ in 0..3 {
                    let password = ask("2FA password: ", true).await?;
                    match client.check_password(password_token, password.as_bytes()).await {
                        Ok(user) => { println!("Signed in as {}.", display_name(&user)); return Ok(()); }
                        Err(SignInError::InvalidPassword(token)) => { eprintln!("Invalid password; try again."); password_token = token; }
                        Err(error) => return Err(error.into()),
                    }
                }
                return Err("invalid 2FA password after three tries".into());
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err("login did not complete".into())
}

async fn count_command(client: &Client, session: &FileSession, list: bool) -> Result<()> {
    if !client.is_authorized().await? { return Err(NotLoggedIn.into()); }
    let defaults = scan::scope_defaults(client).await?;
    let dialogs = scan::scan(client, session).await?;
    let now = i32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()).unwrap_or(i32::MAX);
    if list {
        for item in &dialogs {
            let d = &item.count;
            let muted = count::is_muted(d, defaults, now);
            if d.unread_count <= 0 && !d.unread_mark && !(item.forum && !muted) { continue; }
            let why = match (d.mute_until, defaults.for_kind(d.kind)) {
                (Some(until), _) => format!("own mute_until={until}"),
                (None, Some(until)) => format!("scope default mute_until={until}"),
                (None, None) if item.silent => "silent-only".to_string(),
                (None, None) => "none".to_string(),
            };
            let title = item.title.replace(['\n', '\r', '\t'], " ");
            println!("{}\t{}{}\t{}\tunread_count={}\tunread_mark={}\tmentions={}\tmuted={} ({})",
                match d.folder { Folder::Main => "main", Folder::Archive => "archive" },
                match d.kind { Kind::User => "user", Kind::Group => "group", Kind::Channel => "channel" }, if item.forum { "/forum" } else { "" },
                title, d.unread_count, d.unread_mark, item.mentions, if muted { "yes" } else { "no" }, why);
        }
    }
    println!("{}", count::count(dialogs.iter().map(|d| d.count), defaults, now));
    Ok(())
}

/// What `sky-panel telegram <action>` asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action { Login, Count { list: bool }, Logout }

/// The count needs an account: exit 3 tells the caller to log in first.
#[derive(Debug)]
struct NotLoggedIn;
impl std::fmt::Display for NotLoggedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("not logged in: run sky-panel telegram login") }
}
impl Error for NotLoggedIn {}

pub fn cli(args: &[String]) -> i32 {
    let action = match args {
        [a] if a == "login" => Action::Login,
        [a] if a == "logout" => Action::Logout,
        [a] if a == "count" => Action::Count { list: false },
        [a, flag] if a == "count" && flag == "--list" => Action::Count { list: true },
        _ => { eprintln!("usage: sky-panel telegram login|count [--list]|logout"); return 2; }
    };
    let path = session_path();
    if !matches!(action, Action::Login) && !path.exists() { eprintln!("sky-panel telegram: {NotLoggedIn}"); return 3; }
    let api = match read_api_key(&api_path()) { Ok(api) => api, Err(error) => { eprintln!("sky-panel telegram: {error}"); return 1; } };
    let session = match if matches!(action, Action::Login) { FileSession::load(path.clone()) } else { FileSession::load_read_only(path.clone()) } { Ok(s) => Arc::new(s), Err(error) => { eprintln!("sky-panel telegram: {}: {error}", path.display()); return 1; } };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt, Err(error) => { eprintln!("sky-panel telegram: {error}"); return 1; }
    };
    let result = runtime.block_on(async {
        let SenderPool { runner, handle, updates: _ } = SenderPool::new(Arc::clone(&session), api.id);
        let client = Client::new(handle.clone());
        let task = tokio::spawn(runner.run());
        let result = match action {
            Action::Login => login(&client, &api.hash).await,
            Action::Count { list } => count_command(&client, &session, list).await,
            Action::Logout => async {
                // a session Telegram no longer knows is signed out already: its file goes all the same
                if let Err(error) = client.sign_out().await && !live::auth_lost(&error) { return Err(error.into()); }
                session.delete()?;
                println!("Signed out of Telegram.");
                Ok(())
            }.await,
        };
        handle.quit();
        let _ = task.await;
        result
    });
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("sky-panel telegram: {error}");
            if error.is::<NotLoggedIn>() { 3 } else { 1 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn api_key_parser() {
        assert_eq!(parse_api_key("123\n0123456789abcdef0123456789abcdef\n").expect("good key").id, 123);
        assert!(parse_api_key("123\n").is_err());
        assert!(parse_api_key("bad\n0123456789abcdef0123456789abcdef\n").is_err());
    }
}
