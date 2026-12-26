//! `sky-panel set ...`: the Rust port of `desktop/bin/sky-panel-set` (step 4.3). One binary: `main.rs` hands the
//! arguments after `set` to [`set_main`].
//!
//! The original is a Python script on top of `panel_settings.py`; the schema (defaults, validation, clamping) is the
//! translation in [`crate::settings`], this module is the script: argument parsing, the `get/set/move/add/remove/reset/
//! restore/adopt-order/apps` commands, and the concurrent-writer rule (an exclusive `flock` on `panel.lock`, the stale
//! `seq` rule against `panel.seq`, `panel.json` and `panel.seq` replaced atomically, `panel.json` first).
//!
//! Python semantics reproduced on purpose (each one is an inventory row S1-088..S1-180): messages and the exit code 2 of
//! `error_exit`, the first-match item lookup, Python's `int()`/`float()` grammars, `round()` half to even, the
//! JSON text of `json.dumps(d, indent=2)` (ensure_ascii, `NaN`), non-strict `base64.b64decode`, and the exceptions the
//! original does not catch (exit 1 with a traceback there, with the last traceback line here; deviation M-4.3-1).
//! Everything works on [`Value`], the Python-dict stand-in, so a dict is mutated and validated exactly as in the script.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};

use crate::settings::pyvalue::{self, Value, parse_py_int_wide, py_str_repr, round_half_even};
use crate::settings::{
    BUILTIN_ORDER, Config, Env, FaceStyle, FcMatch, KeyOf, OWN_KINDS, SettingsError, SkyStyle, SystemFcMatch, config_dir, default_doc_raw, default_items_raw,
    default_look_raw, is_hex_colour, is_strip_key, load_value_file, resolve_font, safe_key, unique_keys, validate,
};

/// The commands of `valid_commands`, in the original's order (the text of the "unknown command" error).
const COMMANDS: [&str; 8] = ["get", "set", "move", "add", "remove", "reset", "restore", "adopt-order"];

#[cfg(test)]
mod face_tests {
    use super::*;

    #[test]
    fn set_clock_face_accepts_diablo_and_rejects_invalid_choices() {
        let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
        let mut doc = pyvalue::parse(r#"{"items":[{"kind":"clock"},{"kind":"wifi"}]}"#).expect("doc");
        assert!(set_item(&mut doc, "clock", "face", "diablo", &env).is_ok());
        assert_eq!(items_vec(&mut doc)[0].get("face").and_then(Value::as_str), Some("diablo"));
        assert!(matches!(set_item(&mut doc, "clock", "face", "gothic", &env), Err(Fail::Exit(message)) if message.contains("segments or diablo")));
        assert!(matches!(set_item(&mut doc, "wifi", "face", "diablo", &env), Err(Fail::Exit(message)) if message.contains("only valid for clock")));
    }
}

/// What the process would have done: exit code and the two streams.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Everything besides the arguments the script reads: environment variables, `fc-match`, the working directory.
pub struct Ctx<'a> {
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub fc: &'a dyn FcMatch,
    pub cwd: PathBuf,
    /// `os.getpid()`: was the suffix of the temporary files; no longer read since the files are written by
    /// [`crate::atomic::replace`], which names its own (S2-6). Kept until its constructors in `tests/panel_set_*.rs` drop it.
    pub pid: u32,
}

/// How a command ends other than by success.
enum Fail {
    /// `error_exit(msg)`: stderr `error: <msg>`, exit 2, nothing written.
    Exit(String),
    /// An exception the original does not catch: a traceback and exit 1 there (`Type: message` here).
    Crash(String),
}

type R<T> = Result<T, Fail>;

fn fail<T>(msg: impl Into<String>) -> R<T> {
    Err(Fail::Exit(msg.into()))
}

/// `except ValueError: error_exit(str(err))`: a `TypeError` is not caught by the script (traceback, exit 1).
fn from_settings(e: SettingsError) -> Fail {
    match e {
        SettingsError::Value(m) => Fail::Exit(m),
        SettingsError::Type(m) => Fail::Crash(format!("TypeError: {m}")),
    }
}

fn crash_os(e: &std::io::Error) -> Fail {
    Fail::Crash(format!("OSError: {e}"))
}

// ---------------------------------------------------------------------------------------------------------------
// Value helpers: the dict operations the script uses
// ---------------------------------------------------------------------------------------------------------------

/// `d[key] = val`: replace in place (the key keeps its position) or append.
fn dset(d: &mut Value, key: &str, val: Value) {
    if let Value::Object(o) = d {
        match o.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = val,
            None => o.push((key.to_string(), val)),
        }
    }
}

fn dget_mut<'a>(d: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    match d {
        Value::Object(o) => o.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn str_or_null(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |s| Value::Str(s.to_string()))
}

/// `d["items"]` as an owned list; `d` comes from `load()` so it always is one (an absent key gets `DEFAULT_ITEMS`, as `setdefault`).
fn items_vec(d: &mut Value) -> Vec<Value> {
    match d.get("items") {
        Some(Value::List(l)) => l.clone(),
        _ => {
            let l = default_items_raw();
            dset(d, "items", Value::List(l.clone()));
            l
        }
    }
}

fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(Value::truthy)
}

/// The place of the item `target` names: the one with this id; only when no item has that id, the first of this kind (an own item of an
/// older `panel.json` may have the name of a built-in kind as its id).
fn find_item(items: &[Value], target: &str) -> Option<usize> {
    let by = |field: &str| items.iter().position(|it| it.get(field).and_then(Value::as_str) == Some(target));
    by("id").or_else(|| by("kind"))
}

/// An own item: a command, a launcher or a gap.
fn is_own(it: &Value) -> bool {
    it.get("kind").and_then(Value::as_str).is_some_and(|k| OWN_KINDS.contains(&k))
}

fn kind_repr(it: &Value) -> String {
    it.get("kind").map_or_else(|| "None".to_string(), Value::py_repr)
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// `val.lower() in (null, none)`.
fn is_null_word(val: &str) -> bool {
    matches!(lower(val).as_str(), "null" | "none")
}

/// Python `str.strip()`: `char::is_whitespace` plus the C0 separators U+001C..U+001F that Python counts as whitespace.
fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// `parse_bool(v)`: `Err(message)` is the `ValueError` text.
fn parse_bool(v: &str) -> Result<bool, String> {
    match lower(py_strip(v)).as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("invalid boolean: {}", py_str_repr(v))),
    }
}

/// `float(val)`; `None` when Python raises `ValueError`.
fn pyfloat(val: &str) -> Option<f64> {
    Value::Str(val.to_string()).to_float().ok()
}

/// `int(val)` for a CLI string as a dict value (`Int`, or `BigInt` beyond i64 as Python keeps it); `None` for `ValueError`.
fn pyint_value(val: &str) -> Option<Value> {
    parse_py_int_wide(val).map(int_value)
}

fn int_value(n: i128) -> Value {
    i64::try_from(n).map_or_else(|_| Value::BigInt(n.to_string()), Value::Int)
}

/// `int(round(f))`: `ValueError` for NaN, `OverflowError` for infinity (neither is caught around it in `handle_add`).
fn round_to_int(f: f64) -> Result<Value, Fail> {
    if f.is_nan() {
        return Err(Fail::Crash("ValueError: cannot convert float NaN to integer".into()));
    }
    if f.is_infinite() {
        return Err(Fail::Crash("OverflowError: cannot convert float infinity to integer".into()));
    }
    let r = round_half_even(f);
    Ok(if r.abs() < 9.0e18 { Value::Int(r as i64) } else { Value::BigInt(format!("{r:.0}")) })
}

/// `int(round(float(val)))` where the script catches `ValueError` (`handle_set`): `Err(None)` = caught ValueError (NaN or
/// not a number), `Err(Some(fail))` = the `OverflowError` for infinity that it does not catch.
fn gap_int(val: &str) -> Result<Value, Option<Fail>> {
    let Some(f) = pyfloat(val) else { return Err(None) };
    match round_to_int(f) {
        Ok(v) => Ok(v),
        Err(Fail::Crash(m)) if m.starts_with("ValueError") => Err(None),
        Err(other) => Err(Some(other)),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// handle_set / handle_move / handle_adopt_order / handle_add / handle_remove / handle_restore
// ---------------------------------------------------------------------------------------------------------------

fn handle_set(d: &mut Value, set_args: &[(String, String)], env: &Env) -> R<Config> {
    if set_args.is_empty() {
        return fail("set requires at least one path=value argument");
    }
    if d.get("look").is_none() {
        dset(d, "look", default_look_raw());
    }
    if d.get("items").is_none() {
        dset(d, "items", Value::List(default_items_raw()));
    }
    for (path, val) in set_args {
        if let Some(prop) = path.strip_prefix("look.") {
            set_look(d, prop, val, env)?;
        } else if let Some(rest) = path.strip_prefix("item.") {
            // the property is the last segment: the target may be an id with dots of its own (a tray item, `io.github.app`)
            let Some((target, prop)) = rest.rsplit_once('.') else {
                return fail(format!("invalid item path {}, expected item.<kind_or_id>.<property>", py_str_repr(path)));
            };
            set_item(d, target, prop, val, env)?;
        } else {
            return fail(format!("invalid path {}, expected look.<prop> or item.<target>.<prop>", py_str_repr(path)));
        }
    }
    validate(d, true, env).map_err(from_settings)
}

fn colour_arg(val: &str, nulls_with_empty: bool) -> R<Value> {
    let l = lower(val);
    if l == "null" || l == "none" || (nulls_with_empty && l.is_empty()) {
        return Ok(Value::Null);
    }
    if !is_hex_colour(val) {
        return fail(format!("invalid colour {}, must be #rrggbb", py_str_repr(val)));
    }
    Ok(Value::Str(l))
}

fn font_arg(val: &str, env: &Env) -> R<Value> {
    if is_null_word(val) {
        return Ok(Value::Null);
    }
    resolve_font(&Value::Str(val.to_string()), env).map(|f| font_value(&f)).map_err(from_settings)
}

fn font_value(f: &crate::settings::Font) -> Value {
    Value::Object(vec![("family".into(), Value::Str(f.family.clone())), ("file".into(), Value::Str(f.file.clone()))])
}

fn set_look(d: &mut Value, prop: &str, val: &str, env: &Env) -> R<()> {
    const LOOK_KEYS: [&str; 7] = ["font", "text_scale", "accent", "light", "muted", "text", "gap_scale"];
    if !LOOK_KEYS.contains(&prop) {
        return fail(format!("unknown look property {}", py_str_repr(prop)));
    }
    let new = match prop {
        "font" => font_arg(val, env)?,
        "text_scale" | "gap_scale" => match pyfloat(val) {
            Some(f) => Value::Float(f),
            None => return fail(format!("{prop} must be a number")),
        },
        // accent, light, muted, text
        _ => colour_arg(val, true)?,
    };
    match d.get("look") {
        Some(Value::Object(_)) => {}
        _ => dset(d, "look", default_look_raw()),
    }
    if let Some(look) = dget_mut(d, "look") {
        dset(look, prop, new);
    }
    Ok(())
}

/// `item.<battery|audio|wifi>.menu_icon:<slot>=<value>`: the picture of one row of the power, sound or network menu (a slot is
/// `screen:<connector>`, `touchpad`, `key_sounds`, `echo_cancel`, `airplane` or `hotspot`). An empty value (or the word `null`: what the settings
/// window's reset sends) takes the slot out, so the row goes back to its own picture.
fn set_menu_icon(d: &mut Value, mut items: Vec<Value>, idx: usize, target: &str, slot: &str, val: &str) -> R<()> {
    let kind = items[idx].get("kind").and_then(Value::as_str);
    if !kind.is_some_and(|k| crate::settings::MENU_ICON_KINDS.contains(&k)) {
        return fail(format!("menu_icon only valid for battery, audio and wifi kinds, not {}", kind_repr(&items[idx])));
    }
    if crate::render::menu_icons::Slot::from_key(slot).is_none() {
        return fail(format!("unknown menu_icon slot {} of item {}", py_str_repr(slot), py_str_repr(target)));
    }
    let value = (!(val.is_empty() || is_null_word(val))).then(|| Value::Str(val.to_string()));
    set_in_map(&mut items[idx], "menu_icons", slot, value);
    dset(d, "items", Value::List(items));
    Ok(())
}

/// `item.layout.layout_color:<code>=<#rrggbb>`: the colour of one language's letters, on the bar and in the language menu. Empty or
/// `null` takes it out: the theme's colour again.
fn set_layout_color(d: &mut Value, mut items: Vec<Value>, idx: usize, target: &str, code: &str, val: &str) -> R<()> {
    if items[idx].get("kind").and_then(Value::as_str) != Some("layout") {
        return fail(format!("layout_color only valid for the layout kind, not {}", kind_repr(&items[idx])));
    }
    if !crate::items::layout::NAMES.contains(&code) {
        return fail(format!("unknown layout {} of item {}", py_str_repr(code), py_str_repr(target)));
    }
    let value = if val.is_empty() { Value::Null } else { colour_arg(val, true)? };
    set_in_map(&mut items[idx], "layout_colors", code, Some(value).filter(|v| *v != Value::Null));
    dset(d, "items", Value::List(items));
    Ok(())
}

/// One entry of an item's object `name` put, replaced or (`None`) taken out; an empty object is no object.
fn set_in_map(item: &mut Value, name: &str, entry: &str, value: Option<Value>) {
    let mut map: Vec<(String, Value)> = match item.get(name) {
        Some(Value::Object(o)) => o.clone(),
        _ => Vec::new(),
    };
    map.retain(|(k, _)| k != entry);
    map.extend(value.map(|v| (entry.to_string(), v)));
    if !map.is_empty() {
        dset(item, name, Value::Object(map));
    } else if let Value::Object(o) = item {
        o.retain(|(k, _)| k != name);
    }
}

fn set_item(d: &mut Value, target: &str, prop: &str, val: &str, env: &Env) -> R<()> {
    let mut items = items_vec(d);
    let Some(idx) = find_item(&items, target) else {
        return fail(format!("item {} not found", py_str_repr(target)));
    };
    if let Some(code) = prop.strip_prefix("layout_color:") {
        return set_layout_color(d, items, idx, target, code, val);
    }
    if let Some(slot) = prop.strip_prefix("menu_icon:") {
        return set_menu_icon(d, items, idx, target, slot, val);
    }
    let only = |what: &str, k: &str| -> R<()> {
        if items[idx].get("kind").and_then(Value::as_str) == Some(k) {
            Ok(())
        } else {
            fail(format!("{what} only valid for {k} kind, not {}", kind_repr(&items[idx])))
        }
    };
    let new = match prop {
        "visible" => {
            let b = parse_bool(val).or_else(fail)?;
            if truthy(items[idx].get("fixed")) && !b {
                return fail(format!("cannot hide fixed item {}", py_str_repr(target)));
            }
            Value::Bool(b)
        }
        "scale" => match pyfloat(val) {
            Some(f) => Value::Float(f),
            None => return fail(format!("scale must be a number: {}", py_str_repr(val))),
        },
        "week_numbers" => {
            only("week_numbers", "date")?;
            Value::Bool(parse_bool(val).or_else(fail)?)
        }
        "force_close" => {
            only("force_close", "dock")?;
            Value::Bool(parse_bool(val).or_else(fail)?)
        }
        "split" => {
            only("split", "gpu")?;
            Value::Bool(parse_bool(val).or_else(fail)?)
        }
        // an id of the collection (`items::art`), or `drawn`; whether its folder is there is known to the panel, not to the settings
        "picture" => {
            use crate::items::art;
            if !items[idx].get("kind").and_then(Value::as_str).is_some_and(|k| art::KINDS.contains(&k)) {
                return fail(format!("picture is only for {}", art::KINDS.join(", ")));
            }
            if !art::is_id(val) {
                return fail(format!("picture is the name of a folder of the collection or `{}`, not {}", art::DRAWN, py_str_repr(val)));
            }
            Value::Str(val.into())
        }
        "dbm" => {
            only("dbm", "wifi")?;
            Value::Bool(parse_bool(val).or_else(fail)?)
        }
        "ping" => {
            only("ping", "wifi")?;
            Value::Bool(parse_bool(val).or_else(fail)?)
        }
        "sky" => {
            only("sky", "weather")?;
            match SkyStyle::from_id(val) {
                Some(style) => Value::Str(style.id().into()),
                None => return fail(format!("sky must be epic or flat: {}", py_str_repr(val))),
            }
        }
        "face" => {
            only("face", "clock")?;
            match FaceStyle::from_id(val) {
                Some(style) => Value::Str(style.id().into()),
                None => return fail(format!("face must be segments or diablo: {}", py_str_repr(val))),
            }
        }
        "gap" => match gap_int(val) {
            Ok(v) => v,
            Err(None) => return fail(format!("gap must be an integer: {}", py_str_repr(val))),
            Err(Some(f)) => return Err(f),
        },
        "color" => colour_arg(val, true)?,
        "font" => font_arg(val, env)?,
        "exec" => {
            only("exec", "command")?;
            Value::Str(val.to_string())
        }
        "period" => {
            only("period", "command")?;
            match pyint_value(val) {
                Some(v) => v,
                None => return fail(format!("period must be an integer: {}", py_str_repr(val))),
            }
        }
        "click" => {
            only("click", "command")?;
            if matches!(lower(val).as_str(), "null" | "none" | "") { Value::Null } else { Value::Str(val.to_string()) }
        }
        "app" => {
            only("app", "launcher")?;
            Value::Str(val.to_string())
        }
        "width" => {
            only("width", "gap")?;
            match pyint_value(val) {
                Some(v) => v,
                None => return fail(format!("width must be an integer: {}", py_str_repr(val))),
            }
        }
        _ => return fail(format!("unknown item property {}", py_str_repr(prop))),
    };
    dset(&mut items[idx], prop, new);
    dset(d, "items", Value::List(items));
    Ok(())
}

fn handle_move(d: &mut Value, from_val: Option<&str>, to_val: Option<&str>, env: &Env) -> R<Config> {
    let (Some(from_val), Some(to_val)) = (from_val, to_val) else {
        return fail("move requires from=<idx> and to=<idx>");
    };
    let (Some(from_i), Some(to_j)) = (parse_py_int_wide(from_val), parse_py_int_wide(to_val)) else {
        return fail(format!("invalid move indices: from={}, to={}", py_str_repr(from_val), py_str_repr(to_val)));
    };
    let items = items_vec(d);
    let len = items.len() as i128;
    if !(0 <= from_i && from_i < len) {
        return fail(format!("from index {from_i} out of range (0..{})", len - 1));
    }
    if !(0 <= to_j && to_j < len) {
        return fail(format!("to index {to_j} out of range (0..{})", len - 1));
    }
    let (from_i, to_j) = (from_i as usize, to_j as usize);
    if truthy(items[from_i].get("fixed")) {
        return fail(format!("cannot move fixed item {}", kind_repr(&items[from_i])));
    }
    let fixed_map = |list: &[Value]| -> BTreeMap<String, usize> {
        list.iter()
            .enumerate()
            .filter(|(_, it)| truthy(it.get("fixed")))
            .map(|(i, it)| (it.get("kind").map_or_else(|| "None".to_string(), Value::py_repr), i))
            .collect()
    };
    let before = fixed_map(&items);
    let mut copied = items;
    let moved = copied.remove(from_i);
    copied.insert(to_j, moved);
    if before != fixed_map(&copied) {
        return fail("cannot displace fixed items");
    }
    dset(d, "items", Value::List(copied));
    validate(d, true, env).map_err(from_settings)
}

/// `handle_adopt_order`: Plasma's visible order without crossing fixed anchors or moving absent items. Returns the dict
/// WITHOUT `validate()`, as the original does.
fn handle_adopt_order(d: &mut Value, ids_val: Option<&str>) -> R<()> {
    let Some(ids_val) = ids_val else { return fail("adopt-order requires ids=<kind_or_id,...>") };
    let mut wanted: HashMap<&str, usize> = HashMap::new();
    for (pos, key) in ids_val.split(',').enumerate() {
        if !key.is_empty() {
            wanted.insert(key, pos);
        }
    }
    let items = items_vec(d);
    let id_of = |item: &Value| item.get("id").filter(|id| id.truthy()).map(Value::py_str);
    let names: Vec<KeyOf> = items
        .iter()
        .map(|item| match id_of(item).filter(|_| is_own(item)) {
            Some(id) => KeyOf::Id(id),
            None => KeyOf::Kind(item.get("kind").map_or_else(String::new, Value::py_str)),
        })
        .collect();
    let mut keys = unique_keys(&names);
    for (key, item) in keys.iter_mut().zip(&items) {
        // a built-in item with an id (the tray icon on the bar) goes by it here
        if let Some(id) = id_of(item).filter(|_| !is_own(item)) {
            *key = safe_key(&id);
        }
    }
    let mut result = items.clone();
    let mut start = 0usize;
    for end in 0..=items.len() {
        if end < items.len() && !truthy(items[end].get("fixed")) {
            continue;
        }
        let positions: Vec<usize> = (start..end).filter(|&i| wanted.contains_key(keys[i].as_str())).collect();
        let mut ordered = positions.clone();
        ordered.sort_by_key(|&i| wanted.get(keys[i].as_str()).copied().unwrap_or(0));
        for (pos, from) in positions.iter().zip(ordered) {
            result[*pos] = items[from].clone();
        }
        start = end + 1;
    }
    dset(d, "items", Value::List(result));
    Ok(())
}

fn handle_add(d: &mut Value, kind: Option<&str>, kv_args: &[(String, String)], env: &Env) -> R<Config> {
    let kind = match kind {
        Some(k) if matches!(k, "command" | "launcher" | "gap") => k,
        other => {
            let shown = other.map_or_else(|| "None".to_string(), py_str_repr);
            return fail(format!("invalid or missing kind {shown}, must be command, launcher, or gap"));
        }
    };
    let existing_ids: Vec<Value> = items_vec(d).iter().filter_map(|it| it.get("id").cloned()).collect();
    // dict(kv_args): a repeated key keeps its last value
    let mut kv: HashMap<&str, &str> = HashMap::new();
    for (k, v) in kv_args {
        kv.insert(k, v);
    }
    let prefix = match kind {
        "command" => "c",
        "launcher" => "l",
        _ => "g",
    };
    let item_id = match kv.get("id").copied().filter(|s| !s.is_empty()) {
        Some(id) => {
            if !id.starts_with(prefix) {
                return fail(format!("id for {kind} must start with {}: {}", py_str_repr(prefix), py_str_repr(id)));
            }
            if existing_ids.iter().any(|e| e.as_str() == Some(id)) {
                return fail(format!("duplicate id {}", py_str_repr(id)));
            }
            // the panel knows the item by its key: the id with every character but A-Z a-z 0-9 _ . - replaced
            let key = safe_key(id);
            if BUILTIN_ORDER.contains(&key.as_str()) {
                return fail(format!("id {} is the name of a built-in item, choose another", py_str_repr(id)));
            }
            if is_strip_key(&key) {
                return fail(format!("id {} is the name of a cell of the workspace strip, choose another", py_str_repr(id)));
            }
            let same = items_vec(d).iter().filter(|it| is_own(it)).filter_map(|it| it.get("id").map(Value::py_str)).find(|e| safe_key(e) == key);
            if let Some(other) = same {
                return fail(format!("id {} differs from id {} only in characters that count as the same, choose another", py_str_repr(id), py_str_repr(&other)));
            }
            id.to_string()
        }
        None => {
            let mut n = 1u64;
            while existing_ids.iter().any(|e| e.as_str() == Some(format!("{prefix}{n}").as_str())) {
                n += 1;
            }
            format!("{prefix}{n}")
        }
    };
    let mut new_item: Vec<(String, Value)> = vec![("kind".into(), Value::Str(kind.into())), ("id".into(), Value::Str(item_id))];
    let int_arg = |name: &str, default: &str| -> R<Value> {
        let raw = kv.get(name).copied().unwrap_or(default);
        pyint_value(raw).ok_or_else(|| Fail::Crash(format!("ValueError: invalid literal for int() with base 10: {}", py_str_repr(raw))))
    };
    let float_arg = |name: &str, default: &str| -> R<f64> {
        let raw = kv.get(name).copied().unwrap_or(default);
        pyfloat(raw).ok_or_else(|| Fail::Crash(format!("ValueError: could not convert string to float: {}", py_str_repr(raw))))
    };
    let bool_arg = |name: &str, default: &str| -> R<bool> {
        parse_bool(kv.get(name).copied().unwrap_or(default)).map_err(|m| Fail::Crash(format!("ValueError: {m}")))
    };
    let common = |new_item: &mut Vec<(String, Value)>| -> R<()> {
        new_item.push(("visible".into(), Value::Bool(bool_arg("visible", "true")?)));
        new_item.push(("gap".into(), round_to_int(float_arg("gap", "12")?)?));
        new_item.push(("scale".into(), Value::Float(float_arg("scale", "1.0")?)));
        new_item.push(("color".into(), str_or_null(kv.get("color").copied())));
        new_item.push(("font".into(), str_or_null(kv.get("font").copied())));
        Ok(())
    };
    match kind {
        "command" => {
            let exec_val = kv.get("exec").copied().filter(|s| !py_strip(s).is_empty());
            let Some(exec_val) = exec_val else { return fail("command item requires exec") };
            new_item.push(("exec".into(), Value::Str(py_strip(exec_val).to_string())));
            new_item.push(("period".into(), int_arg("period", "1000")?));
            new_item.push(("click".into(), str_or_null(kv.get("click").copied())));
            common(&mut new_item)?;
        }
        "launcher" => {
            let app_val = kv.get("app").copied().filter(|s| !py_strip(s).is_empty());
            let Some(app_val) = app_val else { return fail("launcher item requires app") };
            new_item.push(("app".into(), Value::Str(py_strip(app_val).to_string())));
            common(&mut new_item)?;
        }
        _ => {
            // width_val = kv.get("width") or kv.get("gap", 20)
            let raw = kv.get("width").copied().filter(|s| !s.is_empty()).or_else(|| kv.get("gap").copied()).unwrap_or("20");
            let f = pyfloat(raw)
                .ok_or_else(|| Fail::Crash(format!("ValueError: could not convert string to float: {}", py_str_repr(raw))))?;
            new_item.push(("width".into(), round_to_int(f)?));
        }
    }
    let mut items = items_vec(d);
    items.push(Value::Object(new_item));
    dset(d, "items", Value::List(items));
    validate(d, true, env).map_err(from_settings)
}

fn handle_remove(d: &mut Value, item_id: Option<&str>, env: &Env) -> R<Config> {
    let Some(item_id) = item_id.filter(|s| !s.is_empty()) else { return fail("remove requires id=<id>") };
    let mut items = items_vec(d);
    let Some(idx) = find_item(&items, item_id) else {
        return fail(format!("item {} not found", py_str_repr(item_id)));
    };
    if truthy(items[idx].get("fixed")) {
        return fail(format!("cannot remove fixed item {}", kind_repr(&items[idx])));
    }
    items.remove(idx);
    dset(d, "items", Value::List(items));
    validate(d, true, env).map_err(from_settings)
}

fn handle_restore(state: Option<&str>, env: &Env) -> R<Config> {
    let Some(state) = state.filter(|s| !s.is_empty()) else { return fail("restore requires state=<base64 json>") };
    let bad = |m: String| Fail::Exit(format!("invalid restore state: {m}"));
    let raw = b64decode_py(state).map_err(bad)?;
    let text = utf8_decode_py(&raw).map_err(bad)?;
    let parsed = json_loads_py(&text).map_err(bad)?;
    validate(&parsed, true, env).map_err(|e| bad(e.to_string()))
}

// ---------------------------------------------------------------------------------------------------------------
// Python library behaviours the restore path leans on (messages are part of the contract)
// ---------------------------------------------------------------------------------------------------------------

/// `base64.b64decode(state.encode("ascii"))` (non-strict `binascii.a2b_base64`): characters outside the alphabet are
/// skipped, `=` only counts towards the padding check at the end. `Err` is `str(exception)`.
fn b64decode_py(state: &str) -> Result<Vec<u8>, String> {
    if let Some((pos, c)) = state.chars().enumerate().find(|(_, c)| !c.is_ascii()) {
        let run_end = state.chars().enumerate().skip(pos).take_while(|(_, c)| !c.is_ascii()).last().map_or(pos, |(i, _)| i);
        return Err(if run_end == pos {
            format!("'ascii' codec can't encode character {} in position {pos}: ordinal not in range(128)", py_char_escape(c))
        } else {
            format!("'ascii' codec can't encode characters in position {pos}-{run_end}: ordinal not in range(128)")
        });
    }
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut quad, mut pads, mut left, mut ndata) = (0u8, 0u8, 0u8, 0usize);
    let mut out = Vec::new();
    for &b in state.as_bytes() {
        if b == b'=' {
            pads = pads.saturating_add(1);
            continue;
        }
        let Some(v) = alphabet.iter().position(|&a| a == b) else { continue };
        let v = v as u8;
        pads = 0;
        ndata += 1;
        match quad {
            0 => {
                left = v;
                quad = 1;
            }
            1 => {
                out.push((left << 2) | (v >> 4));
                left = v & 15;
                quad = 2;
            }
            2 => {
                out.push((left << 4) | (v >> 2));
                left = v & 3;
                quad = 3;
            }
            _ => {
                out.push((left << 6) | v);
                quad = 0;
            }
        }
    }
    match quad {
        0 => Ok(out),
        1 => Err(format!("Invalid base64-encoded string: number of data characters ({ndata}) cannot be 1 more than a multiple of 4")),
        q if q + pads < 4 => Err("Incorrect padding".to_string()),
        _ => Ok(out),
    }
}

/// The `\xNN` / `\uNNNN` / `\UNNNNNNNN` form a codec error text uses for the character it cannot encode.
fn py_char_escape(c: char) -> String {
    let n = c as u32;
    if n <= 0xff {
        format!("'\\x{n:02x}'")
    } else if n <= 0xffff {
        format!("'\\u{n:04x}'")
    } else {
        format!("'\\U{n:08x}'")
    }
}

/// `raw.decode("utf-8")`; `Err` is the `UnicodeDecodeError` text.
fn utf8_decode_py(raw: &[u8]) -> Result<String, String> {
    match std::str::from_utf8(raw) {
        Ok(s) => Ok(s.to_string()),
        Err(e) => {
            let start = e.valid_up_to();
            let lead = raw[start];
            let reason = match e.error_len() {
                None => "unexpected end of data",
                Some(_) if !(0xC2..=0xF4).contains(&lead) => "invalid start byte",
                Some(_) => "invalid continuation byte",
            };
            let end = start + e.error_len().unwrap_or(raw.len() - start);
            Err(if end - start <= 1 {
                format!("'utf-8' codec can't decode byte 0x{lead:02x} in position {start}: {reason}")
            } else {
                format!("'utf-8' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
            })
        }
    }
}

/// `json.loads(text)`; `Err` is `str(JSONDecodeError)` (`msg: line L column C (char P)`). The message and position of the
/// first error come from [`JsonScan`] (a port of CPython's scanner); a document it accepts is parsed by the settings parser.
fn json_loads_py(text: &str) -> Result<Value, String> {
    let chars: Vec<char> = text.chars().collect();
    let located = if chars.first() == Some(&'\u{feff}') {
        Some(("Unexpected UTF-8 BOM (decode using utf-8-sig)".to_string(), 0))
    } else {
        JsonScan { s: &chars }.document()
    };
    let located = match located {
        Some(e) => Some(e),
        None => match pyvalue::parse(text) {
            Ok(v) => return Ok(v),
            // the scanner accepted what the parser rejects: depth limit only; report it like the first error found
            Err(e) => Some((e.0, 0)),
        },
    };
    let (msg, pos) = located.unwrap_or_default();
    let before: String = chars[..pos.min(chars.len())].iter().collect();
    let line = before.matches('\n').count() + 1;
    let col = match before.rfind('\n') {
        Some(i) => before[i + 1..].chars().count() + 1,
        None => pos + 1,
    };
    Err(format!("{msg}: line {line} column {col} (char {pos})"))
}

/// The error half of CPython's `json` scanner (`_json.c` / `decoder.py`, 3.14): where a document stops being JSON and the
/// message for it. Positions are character indices. Only the first error is found; a valid document gives `None`.
struct JsonScan<'a> {
    s: &'a [char],
}

type Scan = Result<usize, (String, usize)>;

impl JsonScan<'_> {
    const MAX_DEPTH: usize = 500;

    fn at(&self, i: usize) -> Option<char> {
        self.s.get(i).copied()
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while matches!(self.at(i), Some(' ' | '\t' | '\n' | '\r')) {
            i += 1;
        }
        i
    }

    fn err<T>(msg: &str, pos: usize) -> Result<T, (String, usize)> {
        Err((msg.to_string(), pos))
    }

    fn document(&self) -> Option<(String, usize)> {
        let start = self.skip_ws(0);
        match self.value(start, 0) {
            Err(e) => Some(e),
            Ok(end) => {
                let end = self.skip_ws(end);
                (end != self.s.len()).then(|| ("Extra data".to_string(), end))
            }
        }
    }

    /// `scan_once`: the index after the value starting at `i`.
    fn value(&self, i: usize, depth: usize) -> Scan {
        if depth > Self::MAX_DEPTH {
            return Self::err("maximum recursion depth exceeded", i);
        }
        let lit = |w: &str| self.s[i..].iter().take(w.len()).collect::<String>() == w;
        match self.at(i) {
            None => Self::err("Expecting value", i),
            Some('"') => self.string(i + 1),
            Some('{') => self.object(i + 1, depth),
            Some('[') => self.array(i + 1, depth),
            Some('n') if lit("null") => Ok(i + 4),
            Some('t') if lit("true") => Ok(i + 4),
            Some('f') if lit("false") => Ok(i + 5),
            Some('N') if lit("NaN") => Ok(i + 3),
            Some('I') if lit("Infinity") => Ok(i + 8),
            Some('-') if lit("-Infinity") => Ok(i + 9),
            Some('-' | '0'..='9') => self.number(i).map_or_else(|| Self::err("Expecting value", i), Ok),
            Some(_) => Self::err("Expecting value", i),
        }
    }

    /// `-?(0|[1-9]\d*)(\.\d+)?([eE][-+]?\d+)?`; `None` when no number starts at `i`.
    fn number(&self, mut i: usize) -> Option<usize> {
        let digit = |j: usize| self.at(j).is_some_and(|c| c.is_ascii_digit());
        if self.at(i) == Some('-') {
            i += 1;
        }
        match self.at(i) {
            Some('0') => i += 1,
            Some('1'..='9') => {
                while digit(i) {
                    i += 1;
                }
            }
            _ => return None,
        }
        if self.at(i) == Some('.') && digit(i + 1) {
            i += 1;
            while digit(i) {
                i += 1;
            }
        }
        if matches!(self.at(i), Some('e' | 'E')) {
            let mut j = i + 1;
            if matches!(self.at(j), Some('+' | '-')) {
                j += 1;
            }
            if digit(j) {
                while digit(j) {
                    j += 1;
                }
                i = j;
            }
        }
        Some(i)
    }

    /// `scanstring`: `i` is the index after the opening quote.
    fn string(&self, mut i: usize) -> Scan {
        let begin = i - 1;
        loop {
            let Some(c) = self.at(i) else { return Self::err("Unterminated string starting at", begin) };
            match c {
                '"' => return Ok(i + 1),
                c if (c as u32) < 0x20 => return Self::err("Invalid control character at", i),
                '\\' => {
                    let Some(esc) = self.at(i + 1) else { return Self::err("Unterminated string starting at", begin) };
                    if esc != 'u' {
                        if !matches!(esc, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') {
                            return Self::err("Invalid \\escape", i);
                        }
                        i += 2;
                    } else {
                        let uni = self.hex4(i + 2).map_or_else(|| Self::err("Invalid \\uXXXX escape", i + 1), Ok)?;
                        i += 6;
                        if (0xd800..=0xdbff).contains(&uni) && self.at(i) == Some('\\') && self.at(i + 1) == Some('u') {
                            self.hex4(i + 2).map_or_else(|| Self::err("Invalid \\uXXXX escape", i + 1), Ok)?;
                            i += 6;
                        }
                    }
                }
                _ => i += 1,
            }
        }
    }

    fn hex4(&self, i: usize) -> Option<u32> {
        let chunk: String = self.s.get(i..i + 4)?.iter().collect();
        if chunk.chars().all(|c| c.is_ascii_hexdigit()) { u32::from_str_radix(&chunk, 16).ok() } else { None }
    }

    /// `JSONObject`: `i` is the index after `{`.
    fn object(&self, mut i: usize, depth: usize) -> Scan {
        if self.at(i) != Some('"') {
            i = self.skip_ws(i);
            match self.at(i) {
                Some('}') => return Ok(i + 1),
                Some('"') => {}
                _ => return Self::err("Expecting property name enclosed in double quotes", i),
            }
        }
        i += 1;
        loop {
            i = self.string(i)?;
            if self.at(i) != Some(':') {
                i = self.skip_ws(i);
                if self.at(i) != Some(':') {
                    return Self::err("Expecting ':' delimiter", i);
                }
            }
            i = self.skip_ws(i + 1);
            i = self.value(i, depth + 1)?;
            i = self.skip_ws(i);
            let next = self.at(i);
            i += 1;
            match next {
                Some('}') => return Ok(i),
                Some(',') => {}
                _ => return Self::err("Expecting ',' delimiter", i - 1),
            }
            let comma = i - 1;
            i = self.skip_ws(i);
            let next = self.at(i);
            i += 1;
            if next != Some('"') {
                if next == Some('}') {
                    return Self::err("Illegal trailing comma before end of object", comma);
                }
                return Self::err("Expecting property name enclosed in double quotes", i - 1);
            }
        }
    }

    /// `JSONArray`: `i` is the index after `[`.
    fn array(&self, mut i: usize, depth: usize) -> Scan {
        i = self.skip_ws(i);
        if self.at(i) == Some(']') {
            return Ok(i + 1);
        }
        loop {
            i = self.value(i, depth + 1)?;
            i = self.skip_ws(i);
            let next = self.at(i);
            i += 1;
            match next {
                Some(']') => return Ok(i),
                Some(',') => {}
                _ => return Self::err("Expecting ',' delimiter", i - 1),
            }
            let comma = i - 1;
            i = self.skip_ws(i);
            if self.at(i) == Some(']') {
                return Self::err("Illegal trailing comma before end of array", comma);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// apps (list_apps)
// ---------------------------------------------------------------------------------------------------------------

/// `Path.rglob("*.desktop")` below `root`: every entry whose name ends in `.desktop` (files, dirs, broken links), directories
/// entered without following symlinks, unreadable directories skipped; sorted as Python sorts `Path`s (component-wise).
fn rglob_desktop(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().ends_with(".desktop") {
                found.push(path.clone());
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Python `str.splitlines()` (line boundaries \n \r \r\n \v \f \x1c \x1d \x1e \x85    ).
fn py_splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if !is_break {
            continue;
        }
        lines.push(&s[start..i]);
        let mut next = i + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|&(_, n)| n == '\n') {
            chars.next();
            next += 1;
        }
        start = next;
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

/// `list_apps()`: `[{"id", "name", "icon"}]` of the installed applications, sorted by lower-cased name.
fn list_apps(ctx: &Ctx) -> Value {
    let home_data = (ctx.env)("XDG_DATA_HOME").filter(|s| !s.is_empty()).unwrap_or_else(|| {
        format!("{}/.local/share", (ctx.env)("HOME").unwrap_or_default().trim_end_matches('/'))
    });
    let mut dirs = vec![home_data];
    let xdg = (ctx.env)("XDG_DATA_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    dirs.extend(xdg.split(':').map(str::to_string));
    let mut found: Vec<(String, HashMap<String, String>)> = Vec::new();
    for base in dirs {
        let root = Path::new(&base).join("applications");
        let root = if base.is_empty() { PathBuf::from("applications") } else { root };
        if !root.is_dir() {
            continue;
        }
        for path in rglob_desktop(&root) {
            let Ok(rel) = path.strip_prefix(&root) else { continue };
            let mut rel = rel.to_string_lossy().into_owned();
            // .with_suffix(""): a name that is only ".desktop" has no suffix to drop
            if rel.len() > ".desktop".len() && !rel.ends_with("/.desktop") {
                rel.truncate(rel.len() - ".desktop".len());
            }
            let app_id = rel.replace('/', "-");
            if found.iter().any(|(id, _)| *id == app_id) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            let mut entry: HashMap<String, String> = HashMap::new();
            let mut in_main = false;
            for line in py_splitlines(&text) {
                let line = py_strip(line);
                if line.starts_with('[') {
                    in_main = line == "[Desktop Entry]";
                } else if in_main && let Some((k, v)) = line.split_once('=') {
                    entry.entry(py_strip(k).to_string()).or_insert_with(|| py_strip(v).to_string());
                }
            }
            found.push((app_id, entry));
        }
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    for (app_id, e) in found {
        let kind_ok = e.get("Type").map_or("Application", String::as_str) == "Application";
        let flag = |k: &str| e.get(k).is_some_and(|v| lower(v) == "true");
        let name = e.get("Name").filter(|n| !n.is_empty());
        let Some(name) = name else { continue };
        if !kind_ok || flag("NoDisplay") || flag("Hidden") {
            continue;
        }
        out.push((
            lower(name),
            Value::Object(vec![
                ("id".into(), Value::Str(app_id)),
                ("name".into(), Value::Str(name.clone())),
                ("icon".into(), Value::Str(e.get("Icon").cloned().unwrap_or_default())),
            ]),
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Value::List(out.into_iter().map(|(_, v)| v).collect())
}

// ---------------------------------------------------------------------------------------------------------------
// save_config + main
// ---------------------------------------------------------------------------------------------------------------

/// `save_config`: `panel.json` first, then (for `seq != 0`) `panel.seq`; both by temporary file + rename (`os.replace` of a
/// `<name>.tmp.<pid>` in the original; [`crate::atomic::replace`] adds a counter of the process to the name).
fn save_config(cfg_path: &Path, seq_path: &Path, d: &Value, seq: i128, before_write: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> R<()> {
    if let Some(parent) = cfg_path.parent() {
        fs::create_dir_all(parent).map_err(|e| crash_os(&e))?;
    }
    let text = format!("{}\n", d.dumps_indent(2));
    before_write(text.as_bytes()).map_err(|e| crash_os(&e))?;
    crate::atomic::replace(cfg_path, text.as_bytes()).map_err(|e| crash_os(&e))?;
    if seq != 0 {
        crate::atomic::replace(seq_path, format!("{seq}\n").as_bytes()).map_err(|e| crash_os(&e))?;
    }
    Ok(())
}

/// `next(v for k, v in args if k == name, None)`.
fn first<'a>(args: &'a [(String, String)], name: &str) -> Option<&'a str> {
    args.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// `sky-panel set <args>`: runs one command of the script against the files below the config dir and returns what the
/// script would have printed and its exit code.
pub fn run_set(args: &[String], ctx: &Ctx) -> Outcome {
    run_trial(args, ctx, &mut |_| Ok(()))
}

/// [`run_set`] for the settings window: `before_write` gets, under `panel.lock`, the exact bytes that are about to replace
/// `panel.json`, so that the window can tell its own texts from a later edit of somebody else. An error from it refuses the write.
pub(crate) fn run_trial(args: &[String], ctx: &Ctx, before_write: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Outcome {
    match run_inner(args, ctx, before_write) {
        Ok(stdout) => Outcome { code: 0, stdout, stderr: String::new() },
        Err(Fail::Exit(msg)) => Outcome { code: 2, stdout: String::new(), stderr: format!("error: {msg}\n") },
        Err(Fail::Crash(msg)) => Outcome { code: 1, stdout: String::new(), stderr: format!("{msg}\n") },
    }
}

fn run_inner(args: &[String], ctx: &Ctx, before_write: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> R<String> {
    let (cmd, raw_args) = match args.split_first() {
        Some((c, rest)) => (c.as_str(), rest),
        None => ("get", &[][..]),
    };
    if cmd == "apps" {
        return Ok(format!("{}\n", list_apps(ctx).dumps()));
    }
    if !COMMANDS.contains(&cmd) {
        return fail(format!("unknown command {}, expected one of {}", py_str_repr(cmd), COMMANDS.join(", ")));
    }
    let mut parsed: Vec<(String, String)> = Vec::new();
    for arg in raw_args {
        let Some((k, v)) = arg.split_once('=') else {
            return fail(format!("invalid argument format {}, expected key=value", py_str_repr(arg)));
        };
        parsed.push((k.to_string(), v.to_string()));
    }
    let mut seq: i128 = 0;
    let mut non_seq: Vec<(String, String)> = Vec::new();
    for (k, v) in parsed {
        if k == "seq" {
            seq = parse_py_int_wide(&v).map_or_else(|| fail(format!("invalid seq {}", py_str_repr(&v))), Ok)?;
        } else {
            non_seq.push((k, v));
        }
    }

    let cdir = config_dir(ctx.env);
    fs::create_dir_all(&cdir).map_err(|e| crash_os(&e))?;
    let lock_path = cdir.join("panel.lock");
    let seq_path = cdir.join("panel.seq");
    let cfg_path = cdir.join("panel.json");
    let env = Env { fc: ctx.fc, cwd: ctx.cwd.clone() };

    // `with open(panel.lock, "w") as lock_file: flock(LOCK_EX)`: blocking, released when the file is closed
    let lock_file = OpenOptions::new().write(true).create(true).truncate(true).open(&lock_path).map_err(|e| crash_os(&e))?;
    flock(&lock_file, FlockOperation::LockExclusive).map_err(|e| Fail::Crash(format!("OSError: {e}")))?;

    let last_seq: i128 = fs::read(&seq_path)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map_or(0, |t| if py_strip(&t).is_empty() { 0 } else { parse_py_int_wide(&t).unwrap_or(0) });
    let stale = cmd != "get" && seq > 0 && seq < last_seq;

    // A panel.json that cannot be used reads as the built-in panel, and the first write would replace the person's file with it:
    // the file is kept beside (`panel.json.broken`, one generation) before that write, and the journal says why (P8-4).
    let broken = crate::settings::unusable(&cfg_path, &env);
    let mut d = load_value_file(&cfg_path, &env);
    let original_items = d.get("items").cloned();

    if cmd != "get" && !stale {
        let new_doc: Value = match cmd {
            "reset" => default_doc_raw(),
            "restore" => handle_restore(first(&non_seq, "state"), &env)?.to_value(),
            "set" => handle_set(&mut d, &non_seq, &env)?.to_value(),
            "move" => handle_move(&mut d, first(&non_seq, "from"), first(&non_seq, "to"), &env)?.to_value(),
            "add" => {
                let kind = first(&non_seq, "kind");
                let kv: Vec<(String, String)> = non_seq.iter().filter(|(k, _)| k != "kind").cloned().collect();
                handle_add(&mut d, kind, &kv, &env)?.to_value()
            }
            "remove" => handle_remove(&mut d, first(&non_seq, "id"), &env)?.to_value(),
            _ => {
                handle_adopt_order(&mut d, first(&non_seq, "ids"))?;
                d.clone()
            }
        };
        d = new_doc;
        if cmd != "adopt-order" || d.get("items") != original_items.as_ref() {
            if let Some(why) = &broken {
                let kept = cfg_path.with_file_name("panel.json.broken");
                fs::copy(&cfg_path, &kept).map_err(|e| crash_os(&e))?;
                crate::log::error("panel-json-set-aside", &[("kept", &kept.display().to_string()), ("why", why)]);
            }
            save_config(&cfg_path, &seq_path, &d, seq, before_write)?;
        }
    }
    drop(lock_file);
    Ok(format!("{}\n", d.dumps_indent(2)))
}

/// Entry point of `sky-panel set <args>` in the real process: real environment, `fc-match`, cwd and pid; prints the
/// streams and returns the exit code.
pub fn set_main(args: &[String]) -> i32 {
    let env = |k: &str| std::env::var(k).ok();
    let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_default(), pid: std::process::id() };
    let out = run_set(args, &ctx);
    let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    out.code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_matches_binascii_edge_cases() {
        assert_eq!(b64decode_py("AB==CD").as_deref(), Ok(&[0x00, 0x10, 0x83][..]));
        assert_eq!(b64decode_py("AB=").unwrap_err(), "Incorrect padding");
        assert_eq!(b64decode_py("A").unwrap_err(), "Invalid base64-encoded string: number of data characters (1) cannot be 1 more than a multiple of 4");
        assert_eq!(b64decode_py("!!").as_deref(), Ok(&[][..]));
    }

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(py_splitlines("a\r\nb\rc\u{2028}d\n"), vec!["a", "b", "c", "d"]);
        assert_eq!(py_splitlines(""), Vec::<&str>::new());
        assert_eq!(py_splitlines("\n"), vec![""]);
    }

    #[test]
    fn a_layout_colour_is_written_read_back_and_removed() {
        let item = |v: &str| Value::Object(vec![("kind".into(), Value::Str(v.into()))]);
        let mut d = Value::Object(vec![("items".into(), Value::List(vec![item("layout"), item("clock")]))]);
        let mut set = |target: &str, prop: &str, val: &str| {
            let items = items_vec(&mut d);
            let idx = find_item(&items, target).expect("item");
            set_layout_color(&mut d, items, idx, target, prop, val).map_err(drop)?;
            Ok::<_, ()>(items_vec(&mut d)[idx].get("layout_colors").cloned())
        };
        assert_eq!(set("layout", "RU", "#c08040"), Ok(Some(Value::Object(vec![("RU".into(), Value::Str("#c08040".into()))]))));
        assert!(set("layout", "XX", "#c08040").is_err() && set("layout", "RU", "brownish").is_err() && set("clock", "RU", "#c08040").is_err());
        assert_eq!(set("layout", "RU", "null"), Ok(None), "the theme's colour again");
    }

    #[test]
    fn the_menu_icons_of_the_battery_and_audio_items_are_written_read_back_and_removed() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let set = |d: &mut Value, target: &str, slot: &str, val: &str| handle_set(d, &[(format!("item.{target}.menu_icon:{slot}"), val.to_string())], &env);
        let icons = |cfg: &Config, kind: &str| cfg.items.iter().find(|i| i.kind.name() == kind).expect(kind).menu_icons.clone();
        let Ok(cfg) = set(&mut d, "battery", "screen:eDP-1", "sky:lower") else { panic!("the battery item takes it") };
        assert_eq!(icons(&cfg, "battery").get("screen:eDP-1").map(String::as_str), Some("sky:lower"));
        assert!(icons(&cfg, "audio").is_empty());
        let Ok(cfg) = set(&mut d, "audio", "touchpad", "input-touchpad") else { panic!("the audio item takes it") };
        assert_eq!(icons(&cfg, "audio").get("touchpad").map(String::as_str), Some("input-touchpad"));
        // replacing keeps one entry per slot
        let Ok(cfg) = set(&mut d, "battery", "screen:eDP-1", "/usr/share/a.svg") else { panic!("replace") };
        assert_eq!(icons(&cfg, "battery").len(), 1);
        assert_eq!(icons(&cfg, "battery").get("screen:eDP-1").map(String::as_str), Some("/usr/share/a.svg"));
        // read back from what was written
        let back = validate(&d, true, &env).expect("valid");
        assert_eq!(icons(&back, "battery"), icons(&cfg, "battery"));
        // an empty value, or `null` (the reset of the settings window), removes the slot; the key goes with the last slot
        let Ok(cfg) = set(&mut d, "battery", "screen:eDP-1", "") else { panic!("remove") };
        assert!(icons(&cfg, "battery").is_empty());
        let battery = items_vec(&mut d).into_iter().find(|i| i.get("kind").and_then(Value::as_str) == Some("battery")).expect("battery");
        assert!(battery.get("menu_icons").is_none());
        let Ok(cfg) = set(&mut d, "audio", "touchpad", "null") else { panic!("null removes") };
        assert!(icons(&cfg, "audio").is_empty());
        // refused: another kind, an unknown slot
        assert!(set(&mut d, "date", "touchpad", "sky:touchpad").is_err());
        assert!(set(&mut d, "battery", "bogus", "sky:lower").is_err());
        assert!(set(&mut d, "battery", "screen:", "sky:lower").is_err());
    }

    #[test]
    fn the_settings_window_writes_split_to_the_gpu_item_only() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let set = |d: &mut Value, target: &str, val: &str| handle_set(d, &[(format!("item.{target}.split"), val.to_string())], &env);
        let split = |cfg: &crate::settings::Config| cfg.items.iter().find(|i| i.kind.name() == "gpu").map(|i| i.split);
        let Ok(cfg) = set(&mut d, "gpu", "false") else { panic!("the GPU item takes it") };
        assert_eq!(split(&cfg), Some(false));
        let Ok(back) = set(&mut d, "gpu", "true") else { panic!("back on") };
        assert_eq!(split(&back), Some(true));
        assert!(set(&mut d, "dock", "false").is_err(), "only the GPU item has it");
    }

    #[test]
    fn the_picture_of_an_icon_is_an_id_of_the_collection_and_the_drawn_one_is_not_written() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let set = |d: &mut Value, target: &str, prop: &str, val: &str| handle_set(d, &[(format!("item.{target}.{prop}"), val.to_string())], &env);
        for kind in crate::items::art::KINDS {
            let Ok(cfg) = set(&mut d, kind, "picture", "flask-2") else { panic!("{kind} takes it") };
            assert!(cfg.items.iter().all(|i| i.picture.as_deref() == (i.kind.name() == kind).then_some("flask-2")));
            let Ok(back) = set(&mut d, kind, "picture", "drawn") else { panic!("back") };
            assert!(back.items.iter().all(|i| i.picture.is_none()));
        }
        assert!(set(&mut d, "clock", "picture", "flask").is_err());
        assert!(set(&mut d, "wifi", "picture", "../flask").is_err() && set(&mut d, "wifi", "picture", "").is_err());
        let Ok(cfg) = set(&mut d, "wifi", "dbm", "false") else { panic!("the Wi-Fi item takes it") };
        assert!(cfg.items.iter().all(|i| i.dbm == (i.kind.name() != "wifi")));
        assert!(set(&mut d, "ping", "dbm", "false").is_err());
        let Ok(cfg) = set(&mut d, "wifi", "ping", "true") else { panic!("the Wi-Fi item takes ping") };
        assert!(cfg.items.iter().all(|i| i.ping == (i.kind.name() == "wifi")));
        assert!(set(&mut d, "ping", "ping", "true").is_err());
        let Ok(cfg) = set(&mut d, "dock", "force_close", "true") else { panic!("the dock takes it") };
        assert!(cfg.items.iter().all(|i| i.force_close == (i.kind.name() == "dock")));
        assert!(set(&mut d, "clock", "force_close", "true").is_err());
    }

    #[test]
    fn the_sky_of_the_weather_menu_is_an_option_of_its_item() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let set = |d: &mut Value, target: &str, val: &str| handle_set(d, &[(format!("item.{target}.sky"), val.to_string())], &env);
        let sky = |cfg: &crate::settings::Config| cfg.items.iter().find(|i| i.kind.name() == "weather").map(|i| {
            let Value::Object(saved) = i.to_value() else { panic!("an item is an object") };
            (i.sky, saved.into_iter().find(|(key, _)| key == "sky").map(|(_, value)| value))
        });
        let Ok(cfg) = set(&mut d, "weather", "flat") else { panic!("the weather item takes it") };
        let (style, saved) = sky(&cfg).expect("weather item");
        assert_eq!((style, saved), (SkyStyle::Flat, Some(Value::Str("flat".into()))));
        let Ok(back) = set(&mut d, "weather", "epic") else { panic!("back") };
        let (style, saved) = sky(&back).expect("weather item");
        assert_eq!((style, saved), (SkyStyle::Epic, None), "the default is not written");
        assert!(set(&mut d, "weather", "blue").is_err());
        assert!(set(&mut d, "gpu", "flat").is_err(), "only the weather item has it");
    }

    #[test]
    fn the_settings_window_writes_week_numbers_to_the_date_item_only() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let set = |d: &mut Value, target: &str, val: &str| handle_set(d, &[(format!("item.{target}.week_numbers"), val.to_string())], &env);
        let Ok(cfg) = set(&mut d, "date", "false") else { panic!("the date item takes it") };
        assert!(!cfg.items.iter().find(|i| i.kind.name() == "date").expect("date").week_numbers);
        assert!(cfg.items.iter().filter(|i| i.kind.name() != "date").all(|i| i.week_numbers));
        let Ok(back) = set(&mut d, "date", "true") else { panic!("back on") };
        assert!(back.items.iter().all(|i| i.week_numbers));
        assert!(set(&mut d, "dock", "false").is_err(), "only the date item has it");
        assert!(set(&mut d, "date", "maybe").is_err(), "a word that is not a boolean");
    }

    #[test]
    fn an_id_is_looked_for_in_all_items_before_a_kind() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let builtin = Value::Object(vec![("kind".into(), Value::Str("cpu".into()))]);
        let own = Value::Object([("kind", "command"), ("id", "cpu"), ("exec", "date")].map(|(k, v)| (k.to_string(), Value::Str(v.into()))).into_iter().collect());
        let start = |items: Vec<Value>| Value::Object(vec![("items".into(), Value::List(items))]);
        let hide = |d: &mut Value| handle_set(d, &[("item.cpu.visible".to_string(), "false".to_string())], &env);
        let shown = |cfg: &Config, kind: &str| cfg.items.iter().find(|i| i.kind.name() == kind).expect(kind).visible;

        let mut d = start(vec![builtin.clone(), own.clone()]);
        let Ok(cfg) = hide(&mut d) else { panic!("the own item takes it") };
        assert!(!shown(&cfg, "command"));
        assert!(shown(&cfg, "cpu"));
        let mut d = start(vec![builtin.clone(), own]);
        let Ok(cfg) = handle_remove(&mut d, Some("cpu"), &env) else { panic!("the own item is removed") };
        assert!(cfg.items.iter().all(|i| i.kind.name() != "command"));
        assert!(cfg.items.iter().any(|i| i.kind.name() == "cpu"));
        // without an item of that id the kind names the built-in one
        let mut d = start(vec![builtin]);
        let Ok(cfg) = hide(&mut d) else { panic!("the built-in item takes it") };
        assert!(!shown(&cfg, "cpu"));
    }

    #[test]
    fn bool_words() {
        assert_eq!(parse_bool(" YES "), Ok(true));
        assert_eq!(parse_bool("Off"), Ok(false));
        assert_eq!(parse_bool("maybe").unwrap_err(), "invalid boolean: 'maybe'");
    }

    #[test]
    fn add_refuses_an_id_whose_key_is_taken() {
        let env = Env { fc: &SystemFcMatch, cwd: std::path::PathBuf::from("/") };
        let mut d = Value::Object(Vec::new());
        let mut add = |kind: &str, id: &str| {
            let args = [("id", id), ("exec", "date"), ("app", "kitty")].map(|(k, v)| (k.to_string(), v.to_string()));
            match handle_add(&mut d, Some(kind), &args, &env) {
                Ok(_) => Ok(()),
                Err(Fail::Exit(why) | Fail::Crash(why)) => Err(why),
            }
        };
        for (kind, id) in [("command", "cpu"), ("command", "clock"), ("launcher", "layout"), ("gap", "gpu")] {
            assert_eq!(add(kind, id), Err(format!("id '{id}' is the name of a built-in item, choose another")));
        }
        assert_eq!(add("command", "c a"), Ok(()));
        assert_eq!(add("command", "c+a"), Err("id 'c+a' differs from id 'c a' only in characters that count as the same, choose another".into()));
        assert_eq!(add("command", "c a"), Err("duplicate id 'c a'".into()));
        assert_eq!(add("command", "c-a"), Ok(()));
        assert_eq!(add("command", "cpu2"), Ok(()));
        assert_eq!(add("command", "cell-1"), Err("id 'cell-1' is the name of a cell of the workspace strip, choose another".into()));
        assert_eq!(add("command", "cell-x"), Ok(()));
    }

    #[test]
    fn adopt_order_moves_two_items_of_one_key_each_by_its_own() {
        let item = |kind: &str, id: Option<&str>| Value::Object([("kind", Some(kind)), ("id", id)].into_iter().filter_map(|(k, v)| Some((k.to_string(), Value::Str(v?.to_string())))).collect());
        let items = vec![item("command", Some("c a")), item("clock", None), item("command", Some("c+a")), item("sni", Some("telegram"))];
        let mut d = Value::Object(vec![("items".into(), Value::List(items.clone()))]);
        assert!(handle_adopt_order(&mut d, Some("c_a-2,telegram,clock,c_a")).is_ok());
        assert_eq!(items_vec(&mut d), [2, 3, 1, 0].map(|n: usize| items[n].clone()));
    }
}
