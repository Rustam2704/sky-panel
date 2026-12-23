//! Event-driven account count for the panel badge.
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grammers_client::Client;
use grammers_mtsender::{InvocationError, SenderPool, UpdatesConfiguration};
use grammers_session::types::{PeerId, PeerRef};
use grammers_session::Session;
use grammers_tl_types as tl;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use tokio::io::unix::AsyncFd;

use super::book::Book;
use super::count::{Dialog, Folder};
use super::scan::{self, Key};
use super::session::FileSession;
use super::wake::{self, Cue};
use tokio::sync::mpsc::UnboundedReceiver;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug)]
pub enum Live { Count(i64), Off(&'static str) }

#[derive(Debug, PartialEq, Eq)]
enum Affected { Peers(Vec<Key>), Scope, Everything, Nothing }

fn message_peer(message: &tl::enums::Message) -> Option<Key> {
    match message {
        tl::enums::Message::Message(m) => Some(scan::key(&m.peer_id)),
        tl::enums::Message::Service(m) => Some(scan::key(&m.peer_id)),
        tl::enums::Message::Empty(_) => None,
    }
}

fn affected(update: &tl::enums::Update) -> Affected {
    use tl::enums::{DialogPeer, NotifyPeer, Update};
    match update {
        Update::NewMessage(u) => message_peer(&u.message).map_or(Affected::Everything, |p| Affected::Peers(vec![p])),
        Update::NewChannelMessage(u) => message_peer(&u.message).map_or(Affected::Everything, |p| Affected::Peers(vec![p])),
        Update::ReadHistoryInbox(u) => Affected::Peers(vec![scan::key(&u.peer)]),
        Update::ReadChannelInbox(u) => Affected::Peers(vec![Key::Channel(u.channel_id)]),
        Update::DialogUnreadMark(u) => match &u.peer {
            DialogPeer::Peer(p) => Affected::Peers(vec![scan::key(&p.peer)]),
            _ => Affected::Everything,
        },
        Update::NotifySettings(u) => match &u.peer {
            NotifyPeer::Peer(p) => Affected::Peers(vec![scan::key(&p.peer)]),
            NotifyPeer::NotifyForumTopic(p) => Affected::Peers(vec![scan::key(&p.peer)]),
            NotifyPeer::NotifyUsers | NotifyPeer::NotifyChats | NotifyPeer::NotifyBroadcasts => Affected::Scope,
            _ => Affected::Everything,
        },
        Update::FolderPeers(u) => Affected::Peers(u.folder_peers.iter().map(|p| { let tl::enums::FolderPeer::Peer(p) = p; scan::key(&p.peer) }).collect()),
        Update::ChannelTooLong(u) => Affected::Peers(vec![Key::Channel(u.channel_id)]),
        Update::Channel(u) => Affected::Peers(vec![Key::Channel(u.channel_id)]),
        Update::DeleteChannelMessages(u) => Affected::Peers(vec![Key::Channel(u.channel_id)]),
        Update::DeleteMessages(_) => Affected::Everything,
        _ => Affected::Nothing,
    }
}

fn now() -> i32 {
    i32::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()).unwrap_or(i32::MAX)
}

fn deadline(book: &Book) -> Option<tokio::time::Instant> {
    let now = now();
    book.next_mute_end(now).map(|end| tokio::time::Instant::now() + Duration::from_secs(u64::try_from(end - now).unwrap_or(0)))
}

fn publish(emit: &dyn Fn(Live), last: &mut Option<i64>, count: i64) {
    if *last != Some(count) {
        *last = Some(count);
        emit(Live::Count(count));
    }
}

fn off(emit: &dyn Fn(Live), last: &mut Option<i64>, why: &'static str) {
    *last = None;
    emit(Live::Off(why));
}

struct FileWatch {
    fd: AsyncFd<OwnedFd>,
    file: PathBuf,
    watched: PathBuf,
    name: std::ffi::OsString,
    wd: i32,
    parent_mode: bool,
}

impl FileWatch {
    fn new(file: &Path) -> io::Result<Self> {
        let dir = file.parent().ok_or_else(|| io::Error::other("session directory missing"))?;
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let (watched, name, parent_mode) = if dir.is_dir() {
            (dir.to_path_buf(), file.file_name().ok_or_else(|| io::Error::other("session filename missing"))?.to_os_string(), false)
        } else {
            (dir.parent().ok_or_else(|| io::Error::other("session parent missing"))?.to_path_buf(), dir.file_name().ok_or_else(|| io::Error::other("session directory name missing"))?.to_os_string(), true)
        };
        let wd = inotify::add_watch(&fd, &watched, WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_TO | WatchFlags::MOVED_FROM | WatchFlags::CLOSE_WRITE | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF)?;
        // SAFETY: OwnedFd keeps the same open descriptor until AsyncFd drops it.
        let fd = unsafe { AsyncFd::register(fd) }.map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self { fd, file: file.to_path_buf(), watched, name, wd, parent_mode })
    }

    fn rearm(&mut self, force: bool) -> io::Result<()> {
        let dir = self.file.parent().ok_or_else(|| io::Error::other("session directory missing"))?;
        let (watched, name, parent_mode) = if dir.is_dir() {
            (dir.to_path_buf(), self.file.file_name().ok_or_else(|| io::Error::other("session filename missing"))?.to_os_string(), false)
        } else {
            (dir.parent().ok_or_else(|| io::Error::other("session parent missing"))?.to_path_buf(), dir.file_name().ok_or_else(|| io::Error::other("session directory name missing"))?.to_os_string(), true)
        };
        if force || self.watched != watched || self.parent_mode != parent_mode {
            let _ = inotify::remove_watch(self.fd.get_ref(), self.wd);
            self.wd = inotify::add_watch(self.fd.get_ref(), &watched, WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_TO | WatchFlags::MOVED_FROM | WatchFlags::CLOSE_WRITE | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF)?;
            self.watched = watched;
            self.name = name;
            self.parent_mode = parent_mode;
        }
        Ok(())
    }

    async fn changed(&mut self) -> io::Result<()> {
        loop {
            let mut ready = self.fd.readable().await?;
            let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = inotify::Reader::new(self.fd.get_ref(), &mut buf);
            let mut changed = false;
            let mut invalidated = false;
            loop {
                match reader.next() {
                    Ok(event) => {
                        let flags = event.events();
                        invalidated |= event.wd() == self.wd && flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED);
                        changed |= flags.contains(ReadFlags::QUEUE_OVERFLOW)
                            || (event.wd() == self.wd && (event.file_name().is_some_and(|name| name.to_bytes() == self.name.as_bytes())
                                || flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED)));
                    }
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            ready.clear_ready();
            if changed { self.rearm(invalidated)?; return Ok(()); }
        }
    }
}

pub(super) fn auth_lost(error: &(dyn std::error::Error + 'static)) -> bool {
    error.downcast_ref::<InvocationError>().is_some_and(|e| matches!(e, InvocationError::Rpc(rpc) if rpc.code == 401 || rpc.name == "AUTH_KEY_UNREGISTERED" || rpc.name == "SESSION_REVOKED"))
}

fn failure_reason(error: &(dyn std::error::Error + 'static), watch: &FileWatch) -> &'static str {
    if !watch.file.exists() || auth_lost(error) { "logged-out" } else { "failed" }
}

async fn refresh_peers(client: &Client, session: &FileSession, book: &mut Book, peers: Vec<Key>) -> Result<()> {
    let mut requested = Vec::new();
    let mut input = Vec::new();
    for key in peers {
        if requested.contains(&key) { continue; }
        let id = match key { Key::User(id) => PeerId::user(id), Key::Chat(id) => PeerId::chat(id), Key::Channel(id) => PeerId::channel(id) };
        let Some(info) = (match id { Some(id) => session.peer(id).await?, None => None }) else {
            refresh_all(client, session, book).await?;
            return Ok(());
        };
        let Some(auth) = info.auth() else {
            refresh_all(client, session, book).await?;
            return Ok(());
        };
        let peer: tl::enums::InputPeer = PeerRef { id: info.id(), auth }.into();
        input.push(tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer }));
        requested.push(key);
    }
    if input.is_empty() { return Ok(()); }
    let tl::enums::messages::PeerDialogs::Dialogs(response) = client.invoke(&tl::functions::messages::GetPeerDialogs { peers: input }).await?;
    session.cache_peers(response.users.iter().map(Into::into).chain(response.chats.iter().map(Into::into)).collect()).await?;
    for entry in response.dialogs {
        if let tl::enums::Dialog::Dialog(d) = entry {
            let key = scan::key(&d.peer);
            let (_, kind) = scan::title_and_kind(&d.peer, &response.users, &response.chats).map_err(|_| io::Error::other("peer details unavailable"))?;
            let tl::enums::PeerNotifySettings::Settings(settings) = d.notify_settings;
            book.put(key, Some(Dialog { folder: if d.folder_id == Some(1) { Folder::Archive } else { Folder::Main }, kind, unread_count: d.unread_count, unread_mark: d.unread_mark, mute_until: settings.mute_until }));
            requested.retain(|p| *p != key);
        }
    }
    for key in requested { book.put(key, None); }
    Ok(())
}

async fn refresh_all(client: &Client, session: &FileSession, book: &mut Book) -> Result<()> {
    let dialogs = scan::scan(client, session).await?;
    book.replace_all(dialogs.into_iter().map(|d| (d.key, d.count)));
    Ok(())
}

async fn connected(session: Arc<FileSession>, api_id: i32, watch: &mut FileWatch, cues: &mut UnboundedReceiver<Cue>, emit: &dyn Fn(Live), last: &mut Option<i64>) -> &'static str {
    let SenderPool { runner, handle, updates } = SenderPool::new(Arc::clone(&session), api_id);
    let client = Client::new(handle.clone());
    let task = tokio::spawn(runner.run());
    let outcome = connected_inner(&client, &session, updates, watch, cues, emit, last).await;
    handle.quit();
    let _ = task.await;
    outcome
}

async fn connected_inner(client: &Client, session: &FileSession, updates: tokio::sync::mpsc::Receiver<grammers_session::updates::UpdatesLike>, watch: &mut FileWatch, cues: &mut UnboundedReceiver<Cue>, emit: &dyn Fn(Live), last: &mut Option<i64>) -> &'static str {
    match client.is_authorized().await {
        Ok(true) => {},
        Ok(false) => return "logged-out",
        Err(error) => return failure_reason(&error, watch),
    }
    let mut book = Book::default();
    if let Err(error) = scan::scope_defaults(client).await.map(|d| book.set_defaults(d)) {
        return failure_reason(error.as_ref(), watch);
    }
    if let Err(error) = refresh_all(client, session, &mut book).await {
        return failure_reason(error.as_ref(), watch);
    }
    publish(emit, last, book.count(now()));
    let mut stream = match client.stream_updates(updates, UpdatesConfiguration { catch_up: true }).await {
        Ok(stream) => stream,
        Err(error) => return failure_reason(error.as_ref(), watch),
    };
    loop {
        let next = deadline(&book);
        tokio::select! {
            event = watch.changed() => {
                if event.is_err() { return "failed"; }
                if !watch.file.exists() { return "logged-out"; }
            }
            update = stream.next_raw() => {
                let raw = match update {
                    Ok((raw, _, _)) => raw,
                    Err(error) => return failure_reason(&error, watch),
                };
                if let Err(error) = stream.sync_update_state().await { return failure_reason(error.as_ref(), watch); }
                let result = match affected(&raw) {
                    Affected::Peers(peers) => refresh_peers(client, session, &mut book, peers).await,
                    Affected::Scope => scan::scope_defaults(client).await.map(|d| book.set_defaults(d)),
                    Affected::Everything => refresh_all(client, session, &mut book).await,
                    Affected::Nothing => Ok(()),
                };
                if let Err(error) = result { return failure_reason(error.as_ref(), watch); }
                publish(emit, last, book.count(now()));
            }
            // woke up or back online: a request makes grammers open a new connection in place of the one its ping found
            // dead (the server then sends updates to it and the stream catches up), and whatever changed meanwhile is read
            // again in full
            Some(cue) = cues.recv() => {
                crate::log::info("telegram-own", &[("state", "recheck"), ("why", match cue { Cue::Woke => "woke", Cue::Online => "online" })]);
                let result = async {
                    client.invoke(&tl::functions::updates::GetState {}).await?;
                    book.set_defaults(scan::scope_defaults(client).await?);
                    refresh_all(client, session, &mut book).await
                }.await;
                if let Err(error) = result { return failure_reason(error.as_ref(), watch); }
                publish(emit, last, book.count(now()));
            }
            () = async { if let Some(at) = next { tokio::time::sleep_until(at).await; } else { std::future::pending().await } } => {
                publish(emit, last, book.count(now()));
            }
        }
    }
}

pub fn spawn(emit: Box<dyn Fn(Live) + Send>) -> io::Result<JoinHandle<()>> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    thread::Builder::new().name("telegram".into()).spawn(move || runtime.block_on(async move {
        let path = super::session_path();
        let mut last = None;
        let (cue_tx, mut cues) = tokio::sync::mpsc::unbounded_channel();
        if let Err(error) = wake::spawn(cue_tx) { crate::log::error("source-failed", &[("source", "telegram-wake"), ("error", &error.to_string())]); }
        let mut watch = match FileWatch::new(&path) {
            Ok(watch) => watch,
            Err(_) => { off(&emit, &mut last, "failed"); return; }
        };
        loop {
            let mut session_used = None;
            let reason = if !super::api_path().is_file() { "no-key" }
                else if !path.is_file() { "no-session" }
                else {
                    match (super::read_api_key(&super::api_path()), FileSession::load(path.clone())) {
                        (Ok(api), Ok(session)) => {
                            let session = Arc::new(session);
                            session_used = Some(Arc::clone(&session));
                            connected(session, api.id, &mut watch, &mut cues, &emit, &mut last).await
                        }
                        _ => "failed",
                    }
                };
            off(&emit, &mut last, reason);
            // the next try: the session file changed (login, logout), or - after a failure, not after a logout - the
            // machine woke or the network came back
            loop {
                tokio::select! {
                    changed = watch.changed() => {
                        if changed.is_err() { return; }
                        // the lost connection wrote the file itself (it does at every connect): no reason to try again at once
                        if reason == "failed" && session_used.as_ref().is_some_and(|s| s.file_is_own()) { continue; }
                        break;
                    }
                    Some(_) = cues.recv() => { if reason == "failed" { break; } }
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tl::{enums as e, types as t};

    fn peer() -> e::Peer { e::Peer::User(t::PeerUser { user_id: 1 }) }
    fn settings() -> e::PeerNotifySettings {
        e::PeerNotifySettings::Settings(t::PeerNotifySettings {
            show_previews: None, silent: None, mute_until: None, ios_sound: None,
            android_sound: None, other_sound: None, stories_muted: None,
            stories_hide_sender: None, stories_ios_sound: None, stories_android_sound: None,
            stories_other_sound: None,
        })
    }
    fn message() -> e::Message {
        e::Message::Service(t::MessageService {
            out: false, mentioned: false, media_unread: false,
            reactions_are_possible: false, silent: false, post: false, legacy: false,
            id: 1, from_id: None, peer_id: peer(), saved_peer_id: None,
            reply_to: None, date: 0, action: e::MessageAction::Empty,
            reactions: None, ttl_period: None,
        })
    }

    #[test]
    fn message_and_read_updates_identify_peer() {
        let want = Affected::Peers(vec![Key::User(1)]);
        assert_eq!(affected(&e::Update::NewMessage(t::UpdateNewMessage { message: message(), pts: 1, pts_count: 1 })), want);
        assert_eq!(affected(&e::Update::NewChannelMessage(t::UpdateNewChannelMessage { message: message(), pts: 1, pts_count: 1 })), want);
        assert_eq!(affected(&e::Update::ReadHistoryInbox(t::UpdateReadHistoryInbox { folder_id: None, peer: peer(), top_msg_id: None, max_id: 1, still_unread_count: 0, pts: 1, pts_count: 1 })), want);
        assert_eq!(affected(&e::Update::ReadChannelInbox(t::UpdateReadChannelInbox { folder_id: None, channel_id: 2, max_id: 1, still_unread_count: 0, pts: 1 })), Affected::Peers(vec![Key::Channel(2)]));
    }

    #[test]
    fn marks_settings_and_folders_identify_peer_or_scope() {
        let want = Affected::Peers(vec![Key::User(1)]);
        assert_eq!(affected(&e::Update::DialogUnreadMark(t::UpdateDialogUnreadMark { unread: true, peer: e::DialogPeer::Peer(t::DialogPeer { peer: peer() }), saved_peer_id: None })), want);
        assert_eq!(affected(&e::Update::NotifySettings(t::UpdateNotifySettings { peer: e::NotifyPeer::Peer(t::NotifyPeer { peer: peer() }), notify_settings: settings() })), want);
        assert_eq!(affected(&e::Update::NotifySettings(t::UpdateNotifySettings { peer: e::NotifyPeer::NotifyForumTopic(t::NotifyForumTopic { peer: peer(), top_msg_id: 1 }), notify_settings: settings() })), want);
        for scope in [e::NotifyPeer::NotifyUsers, e::NotifyPeer::NotifyChats, e::NotifyPeer::NotifyBroadcasts] {
            assert_eq!(affected(&e::Update::NotifySettings(t::UpdateNotifySettings { peer: scope, notify_settings: settings() })), Affected::Scope);
        }
        assert_eq!(affected(&e::Update::FolderPeers(t::UpdateFolderPeers { folder_peers: vec![e::FolderPeer::Peer(t::FolderPeer { peer: peer(), folder_id: 1 })], pts: 1, pts_count: 1 })), want);
    }

    #[test]
    fn channel_delete_and_unrelated_updates() {
        let want = Affected::Peers(vec![Key::Channel(2)]);
        assert_eq!(affected(&e::Update::ChannelTooLong(t::UpdateChannelTooLong { channel_id: 2, pts: None })), want);
        assert_eq!(affected(&e::Update::Channel(t::UpdateChannel { channel_id: 2 })), want);
        assert_eq!(affected(&e::Update::DeleteChannelMessages(t::UpdateDeleteChannelMessages { channel_id: 2, messages: vec![], pts: 1, pts_count: 1 })), want);
        assert_eq!(affected(&e::Update::DeleteMessages(t::UpdateDeleteMessages { messages: vec![], pts: 1, pts_count: 1 })), Affected::Everything);
        assert_eq!(affected(&e::Update::DialogUnreadMark(t::UpdateDialogUnreadMark { unread: true, peer: e::DialogPeer::Folder(t::DialogPeerFolder { folder_id: 1 }), saved_peer_id: None })), Affected::Everything);
        assert_eq!(affected(&e::Update::SavedGifs), Affected::Nothing);
    }
}
