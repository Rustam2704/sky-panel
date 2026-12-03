//! Raw dialogs scan, including the archive and Telegram's notify scopes.

use std::collections::{HashMap, HashSet};
use std::error::Error;

use grammers_client::Client;
use grammers_session::Session;
use grammers_tl_types as tl;

use super::count::{Dialog, Folder, Kind, ScopeDefaults};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Clone)]
pub struct ScannedDialog {
    pub key: Key,
    pub count: Dialog,
    pub title: String,
    pub silent: bool,
    /// A supergroup with topics: Telegram keeps its unread state per topic.
    pub forum: bool,
    pub mentions: i32,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Key { User(i64), Chat(i64), Channel(i64) }

pub(super) fn key(peer: &tl::enums::Peer) -> Key {
    match peer {
        tl::enums::Peer::User(p) => Key::User(p.user_id),
        tl::enums::Peer::Chat(p) => Key::Chat(p.chat_id),
        tl::enums::Peer::Channel(p) => Key::Channel(p.channel_id),
    }
}

pub(super) fn title_and_kind(peer: &tl::enums::Peer, users: &[tl::enums::User], chats: &[tl::enums::Chat]) -> Result<(String, Kind)> {
    match key(peer) {
        Key::User(id) => {
            let user = users.iter().find(|u| u.id() == id).ok_or("dialog user missing from response")?;
            match user {
                tl::enums::User::User(u) => Ok(([u.first_name.as_deref(), u.last_name.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" "), Kind::User)),
                tl::enums::User::Empty(_) => Ok((format!("User {id}"), Kind::User)),
            }
        }
        Key::Chat(id) | Key::Channel(id) => {
            let chat = chats.iter().find(|c| c.id() == id).ok_or("dialog chat missing from response")?;
            match chat {
                tl::enums::Chat::Chat(c) => Ok((c.title.clone(), Kind::Group)),
                tl::enums::Chat::Forbidden(c) => Ok((c.title.clone(), Kind::Group)),
                tl::enums::Chat::Channel(c) => Ok((c.title.clone(), if c.megagroup { Kind::Group } else { Kind::Channel })),
                tl::enums::Chat::ChannelForbidden(c) => Ok((c.title.clone(), if c.megagroup { Kind::Group } else { Kind::Channel })),
                tl::enums::Chat::Community(c) => Ok((c.title.clone(), Kind::Group)),
                tl::enums::Chat::CommunityForbidden(c) => Ok((c.title.clone(), Kind::Group)),
                tl::enums::Chat::Empty(_) => Ok((format!("Chat {id}"), Kind::Group)),
            }
        }
    }
}

fn input_peer(peer: &tl::enums::Peer, users: &[tl::enums::User], chats: &[tl::enums::Chat]) -> Result<tl::enums::InputPeer> {
    Ok(match key(peer) {
        Key::User(id) => {
            let user = users.iter().find(|u| u.id() == id).ok_or("pagination user missing from response")?;
            let hash = match user { tl::enums::User::User(u) => u.access_hash.ok_or("pagination user has no access hash")?, tl::enums::User::Empty(_) => return Err("pagination user is empty".into()) };
            tl::enums::InputPeer::User(tl::types::InputPeerUser { user_id: id, access_hash: hash })
        }
        Key::Chat(id) => tl::enums::InputPeer::Chat(tl::types::InputPeerChat { chat_id: id }),
        Key::Channel(id) => {
            let chat = chats.iter().find(|c| c.id() == id).ok_or("pagination channel missing from response")?;
            let hash = match chat {
                tl::enums::Chat::Channel(c) => c.access_hash.ok_or("pagination channel has no access hash")?,
                tl::enums::Chat::ChannelForbidden(c) => c.access_hash,
                _ => return Err("pagination channel has unexpected type".into()),
            };
            tl::enums::InputPeer::Channel(tl::types::InputPeerChannel { channel_id: id, access_hash: hash })
        }
    })
}

fn message_date(message: &tl::enums::Message) -> Option<(i32, &tl::enums::Peer, i32)> {
    match message {
        tl::enums::Message::Message(m) => Some((m.id, &m.peer_id, m.date)),
        tl::enums::Message::Service(m) => Some((m.id, &m.peer_id, m.date)),
        tl::enums::Message::Empty(_) => None,
    }
}

pub async fn scope_defaults(client: &Client) -> Result<ScopeDefaults> {
    async fn setting(client: &Client, peer: tl::enums::InputNotifyPeer) -> Result<Option<i32>> {
        let tl::enums::PeerNotifySettings::Settings(s) = client.invoke(&tl::functions::account::GetNotifySettings { peer }).await?;
        Ok(s.mute_until)
    }
    Ok(ScopeDefaults {
        users: setting(client, tl::enums::InputNotifyPeer::InputNotifyUsers).await?,
        groups: setting(client, tl::enums::InputNotifyPeer::InputNotifyChats).await?,
        channels: setting(client, tl::enums::InputNotifyPeer::InputNotifyBroadcasts).await?,
    })
}

pub async fn scan(client: &Client, session: &super::session::FileSession) -> Result<Vec<ScannedDialog>> {
    let mut output = Vec::new();
    for (folder_id, folder) in [(0, Folder::Main), (1, Folder::Archive)] {
        let mut seen = HashSet::new();
        let mut offset_date = 0;
        let mut offset_id = 0;
        let mut offset_peer = tl::enums::InputPeer::Empty;
        loop {
            let response = client.invoke(&tl::functions::messages::GetDialogs {
                exclude_pinned: offset_id != 0,
                folder_id: Some(folder_id), offset_date, offset_id,
                offset_peer: offset_peer.clone(), limit: 100, hash: 0,
            }).await?;
            let (dialogs, messages, chats, users, expected) = match response {
                tl::enums::messages::Dialogs::Dialogs(page) => (page.dialogs, page.messages, page.chats, page.users, None),
                tl::enums::messages::Dialogs::Slice(page) => (page.dialogs, page.messages, page.chats, page.users, Some(page.count)),
                tl::enums::messages::Dialogs::NotModified(_) => return Err("dialogs unexpectedly not modified".into()),
            };
            session.cache_peers(users.iter().map(Into::into).chain(chats.iter().map(Into::into)).collect()).await?;
            let page_len = dialogs.len();
            let mut last = None;
            let message_dates: HashMap<_, _> = messages.iter().filter_map(message_date).map(|(id, peer, date)| ((key(peer), id), date)).collect();
            for entry in dialogs {
                let tl::enums::Dialog::Dialog(dialog) = entry else { continue };
                if !dialog.pinned && let Some(&date) = message_dates.get(&(key(&dialog.peer), dialog.top_message)) {
                    last = Some((date, dialog.top_message, input_peer(&dialog.peer, &users, &chats)?));
                }
                if !seen.insert(key(&dialog.peer)) { continue; }
                let (title, kind) = title_and_kind(&dialog.peer, &users, &chats)?;
                let forum = matches!(key(&dialog.peer), Key::Channel(id) if chats.iter().any(|c| matches!(c, tl::enums::Chat::Channel(ch) if ch.id == id && ch.forum)));
                let tl::enums::PeerNotifySettings::Settings(settings) = dialog.notify_settings;
                output.push(ScannedDialog {
                    key: key(&dialog.peer),
                    count: Dialog { folder, kind, unread_count: dialog.unread_count, unread_mark: dialog.unread_mark, mute_until: settings.mute_until },
                    title, silent: settings.silent == Some(true), forum, mentions: dialog.unread_mentions_count,
                });
            }
            if page_len < 100 || expected.is_some_and(|total| seen.len() >= total.max(0) as usize) { break; }
            let Some((date, id, peer)) = last else { return Err("dialogs page has no usable pagination cursor".into()) };
            if id == offset_id && date == offset_date { return Err("dialogs pagination did not advance".into()); }
            offset_date = date;
            offset_id = id;
            offset_peer = peer;
        }
    }
    Ok(output)
}
