//! One owner of the Telegram authorization key: the session data lives here once, and every change is written to the
//! session file (atomically, mode 0600) before the call returns. The semantics of each call are those of grammers'
//! `MemorySession` (0.12), which this replaces rather than wraps, so there is no second copy to keep in step.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use grammers_session::types::{ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};

static NEXT: AtomicU64 = AtomicU64::new(0);

// SessionData itself has no serde implementation in grammers 0.12. Vecs also avoid
// JSON's string-only map-key restriction for PeerId.
#[derive(Serialize, Deserialize)]
struct StoredSession {
    home_dc: i32,
    dc_options: Vec<DcOption>,
    peer_infos: Vec<PeerInfo>,
    updates_state: UpdatesState,
}

impl From<&SessionData> for StoredSession {
    fn from(data: &SessionData) -> Self {
        Self { home_dc: data.home_dc, dc_options: data.dc_options.values().cloned().collect(), peer_infos: data.peer_infos.values().cloned().collect(), updates_state: data.updates_state.clone() }
    }
}

impl From<StoredSession> for SessionData {
    fn from(data: StoredSession) -> Self {
        Self { home_dc: data.home_dc, dc_options: data.dc_options.into_iter().map(|d| (d.id, d)).collect(), peer_infos: data.peer_infos.into_iter().map(|p| (p.id(), p)).collect(), updates_state: data.updates_state }
    }
}

pub struct FileSession {
    path: PathBuf,
    data: Mutex<SessionData>,
    read_only: bool,
    written: std::sync::atomic::AtomicBool,
    /// the bytes of the file as this session read or wrote it last
    on_disk: Mutex<Vec<u8>>,
}

impl FileSession {
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let (data, bytes) = match fs::read(&path) {
            Ok(bytes) => (serde_json::from_slice::<StoredSession>(&bytes).map(SessionData::from).map_err(io::Error::other)?, Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (SessionData::default(), None),
            Err(e) => return Err(e),
        };
        Ok(Self { path, data: Mutex::new(data), read_only: false, written: std::sync::atomic::AtomicBool::new(bytes.is_some()), on_disk: Mutex::new(bytes.unwrap_or_default()) })
    }

    pub fn load_read_only(path: PathBuf) -> io::Result<Self> {
        fs::metadata(&path)?;
        let mut session = Self::load(path)?;
        session.read_only = true;
        Ok(session)
    }

    /// The file holds what this session read or wrote last: a change of it that was seen is the session's own, not a login or a logout.
    pub fn file_is_own(&self) -> bool {
        let own = self.on_disk.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        fs::read(&self.path).is_ok_and(|bytes| bytes == *own)
    }

    pub fn delete(&self) -> io::Result<()> { fs::remove_file(&self.path) }

    fn data(&self) -> io::Result<MutexGuard<'_, SessionData>> { self.data.lock().map_err(|_| io::Error::other("session lock is poisoned")) }

    /// Applies `change` to the data and writes the result; the lock is held across both, so two changes never write
    /// out of order.
    fn change(&self, change: impl FnOnce(&mut SessionData)) -> io::Result<()> {
        let mut data = self.data()?;
        change(&mut data);
        self.persist(&data)
    }

    fn persist(&self, data: &SessionData) -> io::Result<()> {
        if self.read_only { return Ok(()); }
        if self.written.load(Ordering::Relaxed) && !self.path.exists() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "session file was removed"));
        }
        let parent = self.path.parent().ok_or_else(|| io::Error::other("session path has no parent"))?;
        fs::create_dir_all(parent)?;
        let bytes = serde_json::to_vec(&StoredSession::from(data)).map_err(io::Error::other)?;
        let name = self.path.file_name().ok_or_else(|| io::Error::other("session path has no filename"))?.to_string_lossy();
        let temp = parent.join(format!(".{name}.tmp.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let result = (|| {
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            if self.written.load(Ordering::Relaxed) && !self.path.exists() {
                return Err(io::Error::new(io::ErrorKind::NotFound, "session file was removed"));
            }
            fs::rename(&temp, &self.path)
        })();
        if result.is_err() { let _ = fs::remove_file(&temp); }
        if result.is_ok() {
            self.written.store(true, Ordering::Relaxed);
            *self.on_disk.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = bytes;
        }
        result
    }
}

impl Session for FileSession {
    type Error = io::Error;

    fn home_dc_id(&self) -> io::Result<i32> { Ok(self.data()?.home_dc) }
    fn dc_option(&self, id: i32) -> io::Result<Option<DcOption>> { Ok(self.data()?.dc_options.get(&id).cloned()) }
    fn peer(&self, id: PeerId) -> BoxFuture<'_, io::Result<Option<PeerInfo>>> {
        Box::pin(async move { Ok(self.data()?.peer_infos.get(&id).cloned()) })
    }
    fn updates_state(&self) -> BoxFuture<'_, io::Result<UpdatesState>> {
        Box::pin(async move { Ok(self.data()?.updates_state.clone()) })
    }
    fn set_home_dc_id(&self, id: i32) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move { self.change(|d| d.home_dc = id) })
    }
    fn set_dc_option(&self, option: &DcOption) -> BoxFuture<'_, io::Result<()>> {
        let option = option.clone();
        Box::pin(async move { self.change(|d| { d.dc_options.insert(option.id, option); }) })
    }
    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move { self.change(|d| { d.peer_infos.entry(peer.id()).or_insert_with(|| peer.clone()).extend_info(&peer); }) })
    }
    fn cache_peers(&self, peers: Vec<PeerInfo>) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            self.change(|d| for peer in peers { d.peer_infos.entry(peer.id()).or_insert_with(|| peer.clone()).extend_info(&peer); })
        })
    }
    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            self.change(|d| match update {
                UpdateState::All(state) => d.updates_state = state,
                UpdateState::Primary { pts, date, seq } => { d.updates_state.pts = pts; d.updates_state.date = date; d.updates_state.seq = seq; }
                UpdateState::Secondary { qts } => d.updates_state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    d.updates_state.channels.retain(|c| c.id != id);
                    d.updates_state.channels.push(ChannelState { id, pts });
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn round_trip_permissions_and_replace() {
        let dir = crate::scratch::ScratchDir::new("telegram-session");
        let path = dir.join("telegram.session");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let session = FileSession::load(path.clone()).expect("new session");
            session.set_home_dc_id(2).await.expect("first write");
            assert_eq!(fs::metadata(&path).expect("metadata").permissions().mode() & 0o777, 0o600);
            session.set_home_dc_id(3).await.expect("second write");
            let loaded = FileSession::load(path.clone()).expect("load");
            assert_eq!(loaded.home_dc_id().expect("dc"), 3);
            assert_eq!(fs::read_dir(&dir).expect("directory").count(), 1);
        });
    }

    // a lost connection must not take its own writes for a login: it would connect again at once, for ever
    #[test]
    fn the_sessions_own_writes_are_told_from_a_login_and_a_logout() {
        let dir = crate::scratch::ScratchDir::new("telegram-own-writes");
        let path = dir.join("telegram.session");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let session = FileSession::load(path.clone()).expect("new session");
            session.set_home_dc_id(2).await.expect("write");
            assert!(session.file_is_own());
            let login = FileSession::load(path.clone()).expect("second");
            assert!(login.file_is_own(), "as read");
            login.set_home_dc_id(4).await.expect("a login");
            assert!(!session.file_is_own());
            login.delete().expect("a logout");
            assert!(!login.file_is_own());
        });
    }

    #[test]
    fn read_only_changes_stay_in_memory() {
        let dir = crate::scratch::ScratchDir::new("telegram-read-only");
        let path = dir.join("telegram.session");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let writer = FileSession::load(path.clone()).expect("writer");
            writer.set_home_dc_id(2).await.expect("write");
            let before = fs::read(&path).expect("bytes");
            let reader = FileSession::load_read_only(path.clone()).expect("reader");
            reader.set_home_dc_id(3).await.expect("memory change");
            assert_eq!(reader.home_dc_id().expect("memory"), 3);
            assert_eq!(fs::read(&path).expect("bytes"), before);
            assert_eq!(fs::read_dir(&dir).expect("directory").count(), 1);
        });
    }

    #[test]
    fn deleted_session_is_not_recreated() {
        let dir = crate::scratch::ScratchDir::new("telegram-deleted-session");
        let path = dir.join("telegram.session");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async {
            let writer = FileSession::load(path.clone()).expect("writer");
            writer.set_home_dc_id(2).await.expect("write");
            fs::remove_file(&path).expect("delete");
            assert_eq!(writer.set_home_dc_id(3).await.expect_err("must fail").kind(), io::ErrorKind::NotFound);
            assert!(!path.exists());
            assert_eq!(fs::read_dir(&dir).expect("directory").count(), 0);
        });
    }
}
