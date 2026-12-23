//! Luau `achievements` and `leaderboard` globals. Both live in `progress.json` next to the save file: a new game, a
//! cleared save or another slot does not take them away from the player.
//!
//! ```lua
//! achievements.define({ hunter = { title = "Hunter", goal = 10 } })
//! achievements.on_unlock(function(a) toast(a.title) end)
//! achievements.add("hunter", 1)
//!
//! local board = leaderboard.open("race", { order = "low" })
//! local place = board:submit("Ann", 61.4)
//! ```

use std::collections::BTreeMap;

use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value};
use serde_json::{Map, Value as Json, json};
use spark_core::clock::SystemTime;

use crate::convert::*;
use crate::save::{self, Store};

/// The file of its own, open for the whole run.
struct Progress(Store);

const ACHIEVEMENTS: &str = "achievements";
const BOARDS: &str = "boards";
const MAX_SIZE: u32 = 10_000;

struct Achievement {
    title: String,
    description: String,
    goal: f64,
    hidden: bool,
    /// What the game keeps with it (a picture, points).
    data: Option<mlua::RegistryKey>,
    /// Place in the list.
    order: f64,
}

#[derive(Default)]
struct Defined {
    items: BTreeMap<String, Achievement>,
    unlocked: Vec<mlua::RegistryKey>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Changes one of the two parts of the file.
fn part<R>(lua: &Lua, name: &str, change: bool, f: impl FnOnce(&mut Map<String, Json>) -> LuaResult<R>) -> LuaResult<R> {
    let progress = lua.app_data_ref::<Progress>().ok_or_else(|| rt("progress: storage is not available"))?;
    let mut data = progress.0.data(name)?;
    let slot = data.entry(name).or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    let out = match slot {
        Json::Object(map) => f(map)?,
        _ => return Err(rt(format!("{name}: the stored progress is damaged"))),
    };
    drop(data);
    if change {
        progress.0.changed();
    }
    Ok(out)
}

// ---- achievements --------------------------------------------------------------------------

fn define(lua: &Lua, list: Table) -> LuaResult<()> {
    let mut items = Vec::new();
    for pair in list.pairs::<String, Table>() {
        let (id, spec) = pair.map_err(|_| rt("achievements.define: expected { id = { title = ... }, ... }"))?;
        let what = format!("achievements.define: {id}");
        let mut a =
            Achievement { title: id.clone(), description: String::new(), goal: 1.0, hidden: false, data: None, order: f64::INFINITY };
        for field in spec.pairs::<String, Value>() {
            let (key, v) = field?;
            let name = format!("{what}.{key}");
            match key.as_str() {
                "title" => a.title = to_str(&v, &name)?,
                "description" => a.description = to_str(&v, &name)?,
                "goal" => a.goal = f64::from(in_range(to_num(&v, &name)?, f32::MIN_POSITIVE, f32::MAX, &name, "")?),
                "hidden" => a.hidden = v.as_boolean().ok_or_else(|| rt(format!("{name}: expected true or false")))?,
                "order" => a.order = f64::from(to_num(&v, &name)?),
                "data" => a.data = Some(lua.create_registry_value(v)?),
                k => return Err(rt(format!("{what}: unknown field '{k}' (fields: title, description, goal, hidden, order, data)"))),
            }
        }
        items.push((id, a));
    }
    with_defined(lua, |d| {
        d.items.extend(items);
        Ok(())
    })
}

fn with_defined<R>(lua: &Lua, f: impl FnOnce(&mut Defined) -> LuaResult<R>) -> LuaResult<R> {
    let mut defined = lua.app_data_mut::<Defined>().ok_or_else(|| rt("achievements: not available here"))?;
    f(&mut defined)
}

fn goal(lua: &Lua, id: &str, what: &str) -> LuaResult<f64> {
    with_defined(lua, |d| {
        d.items.get(id).map(|a| a.goal).ok_or_else(|| {
            let known: Vec<&str> = d.items.keys().take(20).map(String::as_str).collect();
            rt(format!("{what}: no achievement '{id}' (defined: {})", known.join(", ")))
        })
    })
}

/// Moves the progress; true when that unlocked it. Progress never goes back, and what is unlocked stays so.
fn advance(lua: &Lua, id: &str, what: &str, to: impl FnOnce(f64, f64) -> f64) -> LuaResult<bool> {
    let goal = goal(lua, id, what)?;
    let mut moved = false;
    let fresh = part(lua, ACHIEVEMENTS, false, |map| {
        let old = map.get(id);
        let before = old.and_then(|o| o["progress"].as_f64()).unwrap_or(0.0);
        let time = old.and_then(|o| o["time"].as_u64());
        let next = to(before, goal);
        if !next.is_finite() {
            return Err(rt(format!("{what}: the progress must be a finite number")));
        }
        let next = next.min(goal).max(before);
        let fresh = time.is_none() && next >= goal;
        moved = fresh || next != before;
        if moved {
            map.insert(id.to_string(), json!({ "progress": next, "time": if fresh { Some(now()) } else { time } }));
        }
        Ok(fresh)
    })?;
    if moved {
        part(lua, ACHIEVEMENTS, true, |_| Ok(()))?;
    }
    if fresh {
        let about = info(lua, id, what)?;
        let calls = with_defined(lua, |d| d.unlocked.iter().map(|k| lua.registry_value::<Function>(k)).collect::<LuaResult<Vec<_>>>())?;
        for f in calls {
            crate::debugger::call::<()>(lua, &f, about.clone())?;
        }
    }
    Ok(fresh)
}

fn info(lua: &Lua, id: &str, what: &str) -> LuaResult<Table> {
    goal(lua, id, what)?;
    let (progress, time) = part(lua, ACHIEVEMENTS, false, |map| {
        let old = map.get(id);
        Ok((old.and_then(|o| o["progress"].as_f64()).unwrap_or(0.0), old.and_then(|o| o["time"].as_u64())))
    })?;
    let t = lua.create_table()?;
    with_defined(lua, |d| {
        let Some(a) = d.items.get(id) else { return Ok(()) };
        t.set("id", id)?;
        t.set("title", a.title.as_str())?;
        t.set("description", a.description.as_str())?;
        t.set("goal", a.goal)?;
        t.set("progress", progress.min(a.goal))?;
        t.set("hidden", a.hidden)?;
        t.set("unlocked", time.is_some())?;
        t.set("time", time)?;
        if let Some(data) = &a.data {
            t.set("data", lua.registry_value::<Value>(data)?)?;
        }
        Ok(())
    })?;
    Ok(t)
}

fn install_achievements(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_app_data(Defined::default());
    let t = lua.create_table()?;
    t.set("define", lua.create_function(define)?)?;
    t.set("unlock", lua.create_function(|lua, id: String| advance(lua, &id, "achievements.unlock", |_, goal| goal))?)?;
    t.set(
        "add",
        lua.create_function(|lua, (id, by): (String, Option<f64>)| {
            advance(lua, &id, "achievements.add", |old, _| old + by.unwrap_or(1.0))
        })?,
    )?;
    t.set("set", lua.create_function(|lua, (id, to): (String, f64)| advance(lua, &id, "achievements.set", |_, _| to))?)?;
    t.set("get", lua.create_function(|lua, id: String| info(lua, &id, "achievements.get"))?)?;
    t.set(
        "list",
        lua.create_function(|lua, ()| {
            let mut ids = with_defined(lua, |d| Ok(d.items.iter().map(|(id, a)| (a.order, id.clone())).collect::<Vec<_>>()))?;
            ids.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            ids.iter().map(|(_, id)| info(lua, id, "achievements.list")).collect::<LuaResult<Vec<_>>>()
        })?,
    )?;
    t.set(
        "on_unlock",
        lua.create_function(|lua, f: Function| {
            let key = lua.create_registry_value(f)?;
            with_defined(lua, |d| {
                d.unlocked.push(key);
                Ok(())
            })
        })?,
    )?;
    t.set(
        "reset",
        lua.create_function(|lua, id: Option<String>| {
            part(lua, ACHIEVEMENTS, true, |map| {
                match id {
                    Some(id) => drop(map.remove(&id)),
                    None => map.clear(),
                }
                Ok(())
            })
        })?,
    )?;
    g.set("achievements", t)
}

// ---- boards on this computer ---------------------------------------------------------------

struct Board {
    name: String,
    low: bool,
    size: usize,
    /// One line for a player, the best one.
    best: bool,
}

/// Whether `a` stands above `b`.
fn above(low: bool, a: f64, b: f64) -> bool {
    if low { a < b } else { a > b }
}

fn entry_score(entry: &Json) -> f64 {
    entry["score"].as_f64().unwrap_or(0.0)
}

fn check_player(player: &str, what: &str) -> LuaResult<()> {
    if player.is_empty() || player.chars().count() > 64 || player.chars().any(char::is_control) {
        return Err(rt(format!("{what}: a player's name has 1 to 64 letters, got '{player}'")));
    }
    Ok(())
}

fn check_board(name: &str, what: &str) -> LuaResult<()> {
    let ok = (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok { Ok(()) } else { Err(rt(format!("{what}: a board is named with 1 to 64 letters, digits, '_', '-' or '.', got '{name}'"))) }
}

impl Board {
    fn submit(&self, lua: &Lua, player: &str, score: f64, data: Json) -> LuaResult<Option<usize>> {
        check_player(player, "board:submit")?;
        if !score.is_finite() {
            return Err(rt("board:submit: the score must be a finite number"));
        }
        part(lua, BOARDS, true, |map| {
            let slot = map.entry(&self.name).or_insert_with(|| json!([]));
            if !slot.is_array() {
                *slot = json!([]);
            }
            let Json::Array(list) = slot else { return Ok(None) };
            if self.best
                && let Some(old) = list.iter().position(|e| e["player"] == player)
            {
                if !above(self.low, score, entry_score(&list[old])) {
                    return Ok(Some(old + 1));
                }
                list.remove(old);
            }
            // Of two equal results the first one made stands higher.
            let at = list.iter().position(|e| above(self.low, score, entry_score(e))).unwrap_or(list.len());
            list.insert(at, json!({ "player": player, "score": score, "time": now(), "data": data }));
            list.truncate(self.size);
            Ok((at < self.size).then_some(at + 1))
        })
    }
}

/// Lines `from`.. of a board with their places.
fn lines(lua: &Lua, list: &[Json], from: usize, count: usize) -> LuaResult<Value> {
    let rows: Vec<Json> = list
        .iter()
        .enumerate()
        .skip(from)
        .take(count)
        .map(|(i, e)| json!({ "place": i + 1, "player": e["player"], "score": e["score"], "time": e["time"], "data": e["data"] }))
        .collect();
    if rows.is_empty() { lua.create_table().map(Value::Table) } else { save::json_to_lua(lua, &Json::Array(rows)) }
}

fn stored(lua: &Lua, name: &str) -> LuaResult<Vec<Json>> {
    part(lua, BOARDS, false, |map| Ok(map.get(name).and_then(Json::as_array).cloned().unwrap_or_default()))
}

impl UserData for Board {
    fn add_fields<F: mlua::UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("name", |_, b| Ok(b.name.clone()));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("submit", |lua, b, (player, score, data): (String, f64, Value)| {
            b.submit(lua, &player, score, save::to_json_for(&data, "board:submit data", "keep")?)
        });
        m.add_method("top", |lua, b, count: Option<usize>| lines(lua, &stored(lua, &b.name)?, 0, count.unwrap_or(10)));
        m.add_method("around", |lua, b, (player, count): (String, Option<usize>)| {
            let list = stored(lua, &b.name)?;
            let Some(at) = list.iter().position(|e| e["player"] == player.as_str()) else { return lines(lua, &[], 0, 0) };
            let count = count.unwrap_or(5);
            lines(lua, &list, at.saturating_sub(count / 2), count)
        });
        m.add_method("place", |lua, b, player: String| {
            Ok(stored(lua, &b.name)?.iter().position(|e| e["player"] == player.as_str()).map(|i| i + 1))
        });
        m.add_method("clear", |lua, b, ()| {
            part(lua, BOARDS, true, |map| {
                map.remove(&b.name);
                Ok(())
            })
        });
    }
}

fn open(_: &Lua, (name, opts): (String, Option<Table>)) -> LuaResult<Board> {
    let what = "leaderboard.open";
    check_board(&name, what)?;
    let mut board = Board { name, low: false, size: 100, best: false };
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, v) = pair?;
        let field = format!("{what}: {key}");
        match key.as_str() {
            "order" => match to_str(&v, &field)?.as_str() {
                "high" => board.low = false,
                "low" => board.low = true,
                o => return Err(rt(format!("{field}: unknown order '{o}' (one of high, low)"))),
            },
            "size" => board.size = whole_in_range(to_num(&v, &field)? as u32, 1, MAX_SIZE, &field)? as usize,
            "best" => board.best = v.as_boolean().ok_or_else(|| rt(format!("{field}: expected true or false")))?,
            k => return Err(rt(format!("{what}: unknown option '{k}' (options: order, size, best)"))),
        }
    }
    Ok(board)
}

// ---- boards on a server --------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod online {
    use super::*;
    use crate::http;
    use crate::loading::LuaLoading;

    /// A board of `spark scores`, or of any server that speaks the same few words.
    pub(super) struct Online {
        url: String,
    }

    /// Goes with every result: the server lets only its owner change a name. Made once for a player.
    fn key(lua: &Lua) -> LuaResult<String> {
        let progress = lua.app_data_ref::<Progress>().ok_or_else(|| rt("leaderboard: storage is not available"))?;
        let mut data = progress.0.data("leaderboard")?;
        if let Some(key) = data.get("key").and_then(Json::as_str) {
            return Ok(key.to_string());
        }
        let key = spark_net::new_secret();
        data.insert("key".into(), json!(key));
        drop(data);
        progress.0.changed();
        Ok(key)
    }

    /// Everything outside the plain letters, as a URL wants it.
    fn escaped(text: &str) -> String {
        let mut out = String::new();
        for b in text.bytes() {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(char::from(b)),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }

    impl Online {
        pub(super) fn new(url: &str, name: &str) -> LuaResult<Self> {
            check_board(name, "leaderboard.online")?;
            Ok(Self { url: format!("{}/boards/{name}", url.trim_end_matches('/')) })
        }

        fn ask(&self, lua: &Lua, query: &str) -> LuaResult<LuaLoading> {
            http::json(lua, &format!("{}?{query}", self.url), None, "leaderboard")
        }
    }

    impl UserData for Online {
        fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
            m.add_method("submit", |lua, b, (player, score, data): (String, f64, Value)| {
                check_player(&player, "board:submit")?;
                if !score.is_finite() {
                    return Err(rt("board:submit: the score must be a finite number"));
                }
                let data = save::to_json_for(&data, "board:submit data", "send")?;
                let said = json!({ "player": player, "score": score, "data": data, "key": key(lua)? });
                http::json(lua, &b.url, Some(said), "leaderboard")
            });
            m.add_method("top", |lua, b, count: Option<u32>| b.ask(lua, &format!("limit={}", count.unwrap_or(10))));
            m.add_method("around", |lua, b, (player, count): (String, Option<u32>)| {
                check_player(&player, "board:around")?;
                b.ask(lua, &format!("limit={}&around={}", count.unwrap_or(5), escaped(&player)))
            });
        }
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let save_path = lua.app_data_ref::<save::SavePath>().and_then(|p| p.0.clone());
    let own = lua.app_data_ref::<save::IsolatedStorage>().is_some();
    let path = save_path.map(|p| if own { save::sibling(&p, ".progress.json") } else { p.with_file_name("progress.json") });
    lua.set_app_data(Progress(Store::open(path, Map::new())));
    install_achievements(lua, g)?;
    let t = lua.create_table()?;
    t.set("open", lua.create_function(open)?)?;
    #[cfg(not(target_arch = "wasm32"))]
    t.set("online", lua.create_function(|_, (url, name): (String, String)| online::Online::new(&url, &name))?)?;
    #[cfg(target_arch = "wasm32")]
    t.set(
        "online",
        lua.create_function(|_, _: mlua::MultiValue| -> LuaResult<()> { Err(rt("leaderboard.online is not available in the browser")) })?,
    )?;
    g.set("leaderboard", t)
}

/// End of frame: what changed goes to the disk.
pub(crate) fn flush_frame(lua: &Lua) {
    if let Some(mut p) = lua.app_data_mut::<Progress>() {
        p.0.flush_frame();
    }
}

pub(crate) fn flush(lua: &Lua) -> LuaResult<()> {
    match lua.app_data_mut::<Progress>() {
        Some(mut p) => p.0.flush_now().map_err(rt),
        None => Ok(()),
    }
}
