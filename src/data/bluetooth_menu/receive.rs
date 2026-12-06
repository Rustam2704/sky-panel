//! BlueDevil's receiver policy. OBEX availability is checked on the session bus only during a Bluetooth read.

use std::fs;
use std::path::PathBuf;

use zbus::blocking::Proxy;

use super::ReceiveMode;

const OBEX: &str = "org.bluez.obex";

fn body(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line).strip_suffix(b"\r").unwrap_or_else(|| line.strip_suffix(b"\n").unwrap_or(line))
}

fn group(line: &[u8]) -> Option<&[u8]> {
    body(line).trim_ascii().strip_prefix(b"[")?.strip_suffix(b"]")
}

fn value(line: &[u8]) -> Option<&[u8]> {
    let line = body(line);
    let eq = line.iter().position(|&byte| byte == b'=')?;
    (line[..eq].trim_ascii() == b"autoAccept").then_some(line[eq + 1..].trim_ascii())
}

pub(super) fn parse(text: &[u8]) -> ReceiveMode {
    let mut general = false;
    let mut mode = ReceiveMode::Ask;
    for line in text.split_inclusive(|&byte| byte == b'\n') {
        if let Some(name) = group(line) {
            general = name == b"General";
        } else if general && let Some(raw) = value(line) {
            mode = match raw { b"1" => ReceiveMode::Trusted, b"2" => ReceiveMode::Always, _ => ReceiveMode::Ask };
        }
    }
    mode
}

/// Change only the receiver key's line, preserving all other bytes and the old line ending.
pub(super) fn edit(text: &[u8], mode: ReceiveMode) -> Vec<u8> {
    let digit = match mode { ReceiveMode::Ask => b'0', ReceiveMode::Trusted => b'1', ReceiveMode::Always => b'2' };
    let mut general = false;
    let mut insert = None;
    let mut replace = None;
    let mut offset = 0;
    for line in text.split_inclusive(|&byte| byte == b'\n') {
        if let Some(name) = group(line) {
            general = name == b"General";
            if general { insert = Some(offset + line.len()); }
        } else if general {
            if value(line).is_some() { replace = Some((offset, offset + line.len())); }
            insert = Some(offset + line.len());
        }
        offset += line.len();
    }
    let mut out = Vec::with_capacity(text.len() + 24);
    if let Some((start, end)) = replace {
        out.extend_from_slice(&text[..start]);
        out.extend_from_slice(b"autoAccept=");
        out.push(digit);
        if text[start..end].ends_with(b"\r\n") { out.extend_from_slice(b"\r\n"); }
        else if text[start..end].ends_with(b"\n") { out.push(b'\n'); }
        out.extend_from_slice(&text[end..]);
    } else if let Some(at) = insert {
        out.extend_from_slice(&text[..at]);
        if !out.is_empty() && !out.ends_with(b"\n") { out.push(b'\n'); }
        out.extend_from_slice(b"autoAccept=");
        out.push(digit);
        out.push(b'\n');
        out.extend_from_slice(&text[at..]);
    } else {
        out.extend_from_slice(text);
        if !out.is_empty() && !out.ends_with(b"\n") { out.push(b'\n'); }
        out.extend_from_slice(b"[General]\nautoAccept=");
        out.push(digit);
        out.push(b'\n');
    }
    out
}

fn path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config"))).ok_or("Cannot find the user configuration directory")?;
    Ok(base.join("bluedevilreceiverrc"))
}

fn obex_available() -> bool {
    // the panel's own session connection: zbus's Connection::session() leaves a pool thread that wakes every 500 ms (dbus::connect_session)
    let Ok(bus) = crate::dbus::connect_session() else { return false };
    let Ok(proxy) = Proxy::new(&bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus") else { return false };
    let owner: bool = proxy.call("NameHasOwner", &(OBEX,)).unwrap_or(false);
    if owner { return true; }
    let names: Vec<String> = proxy.call("ListActivatableNames", &()).unwrap_or_default();
    names.iter().any(|name| name == OBEX)
}

pub(super) fn read() -> Option<ReceiveMode> {
    if !obex_available() { return None; }
    let text = path().ok().and_then(|path| fs::read(path).ok()).unwrap_or_default();
    Some(parse(&text))
}

pub(super) fn write(mode: ReceiveMode) -> Result<(), String> {
    let path = path()?;
    let text = match fs::read(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    let parent = path.parent().ok_or("Cannot find the user configuration directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    crate::atomic::replace(&path, &edit(&text, mode)).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_ini_defaults_and_updates_only_its_key() {
        assert_eq!(edit(b"", ReceiveMode::Always), b"[General]\nautoAccept=2\n");
        let text = b"[General]\nsaveUrl=file:///home/a\nautoAccept=0\ncustom=\xff\n[Other]\nautoAccept=1\nkeep=yes\n";
        assert_eq!(edit(text, ReceiveMode::Always), b"[General]\nsaveUrl=file:///home/a\nautoAccept=2\ncustom=\xff\n[Other]\nautoAccept=1\nkeep=yes\n");
        let text = b"[General]\nsaveUrl=file:///home/a\n[Other]\nkeep=yes\n";
        assert_eq!(edit(text, ReceiveMode::Trusted), b"[General]\nsaveUrl=file:///home/a\nautoAccept=1\n[Other]\nkeep=yes\n");
        assert_eq!(parse(b"[General]\nautoAccept=1\n"), ReceiveMode::Trusted);
        assert_eq!(parse(b"[General]\nautoAccept=garbage\n"), ReceiveMode::Ask);
        assert_eq!(parse(b"[Other]\nautoAccept=2\n"), ReceiveMode::Ask);
    }
}
