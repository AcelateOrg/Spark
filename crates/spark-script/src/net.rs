//! `net`: named messages between a host and its clients (ADR 0008).
//!
//! ```lua
//! net.host({ port = 7777 })                  -- or net.join("192.168.1.5:7777")
//! net.on("join", function(peer) net.send(peer, "hello", { map = "arena" }) end)
//! net.on("move", function(peer, data) print(peer, data.position) end)
//! net.send("all", "move", { position = vec3(1, 2, 3) })
//! ```
//! Messages are handled at the start of the frame, before `fixed_update`, in the order they arrived.

use std::cell::RefCell;

use mlua::{ErrorContext, Function, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_net::{Channel, Event, HostConfig, Invite, Net, Target};

use crate::convert::*;

const HANDLERS: &str = "spark.net.handlers";

/// Names `net.on` takes besides message names.
const BUILT_IN: [&str; 3] = ["join", "leave", "migrate"];

#[derive(Default)]
struct State {
    net: Option<Net>,
    /// False in the editor's frozen preview.
    allowed: bool,
    /// The name of the game (`title` of game.toml): clients of another game are refused.
    game: String,
    /// Replicated objects (ADR 0009 step G5).
    rep: crate::replicate::Replication,
    /// Changes when a session is explicitly replaced or closed.
    session_epoch: u64,
    /// Byte counters of each peer at the last overlay update (rates in the F1 overlay).
    counters: std::collections::BTreeMap<u32, (u64, u64)>,
    /// When the overlay rates were last measured, and the rates (in, out bytes per second) per peer.
    rates_at: Option<spark_core::clock::Instant>,
    rates: std::collections::BTreeMap<u32, (f64, f64)>,
    /// `spark test` with several players: host and join go through this in-process network instead of UDP.
    lab: Option<spark_net::NetLab>,
    /// Message names without a handler that were already reported.
    unhandled: std::collections::BTreeSet<String>,
    /// Host: how many messages of each player made a handler fail.
    failures: std::collections::BTreeMap<u32, u64>,
}

/// Most names the "no handler" warning is written for: the names come from the network.
const MAX_UNHANDLED: usize = 32;

fn state(lua: &Lua) -> LuaResult<mlua::AppDataRef<'_, RefCell<State>>> {
    lua.app_data_ref::<RefCell<State>>().ok_or_else(|| rt("net is not available"))
}

pub(crate) fn session_epoch(lua: &Lua) -> LuaResult<u64> {
    Ok(state(lua)?.borrow().session_epoch)
}

fn net_err(what: &str, e: String) -> mlua::Error {
    rt(format!("{what}: {e}"))
}

struct NetRef;

impl UserData for NetRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // Before the welcome the transport has no player number yet (its internal 0 is not a peer).
        f.add_field_method_get("id", |lua, _| {
            Ok(state(lua)?.borrow().net.as_ref().filter(|n| !n.is_closed() && !n.is_joining()).map(Net::id))
        });
        f.add_field_method_get("dedicated", |lua, _| with(lua, |w| Ok(w.serve.is_some())));
        f.add_field_method_get("is_host", |lua, _| Ok(state(lua)?.borrow().net.as_ref().is_some_and(Net::is_host)));
        f.add_field_method_get("connected", |lua, _| {
            Ok(state(lua)?.borrow().net.as_ref().is_some_and(|n| !n.is_closed() && !n.is_joining()))
        });
        f.add_field_method_get("joining", |lua, _| Ok(state(lua)?.borrow().net.as_ref().is_some_and(Net::is_joining)));
        f.add_field_method_get("reconnecting", |lua, _| Ok(state(lua)?.borrow().net.as_ref().is_some_and(Net::is_reconnecting)));
        // Host: its fixed-step tick. Client: the host's tick now (estimated), the shared time base of a match.
        f.add_field_method_get("tick", |lua, _| {
            Ok(state(lua)?.borrow().net.as_ref().filter(|n| !n.is_closed() && !n.is_joining()).map(Net::tick))
        });
        f.add_field_method_get("host_key", |lua, _| Ok(state(lua)?.borrow().net.as_ref().and_then(Net::host_key)));
        f.add_field_method_get("invite", |lua, _| {
            let s = state(lua)?;
            let s = s.borrow();
            Ok(s.net.as_ref().and_then(Net::invite).map(|invite| invite.line(spark_net::invite::GAME)))
        });
        f.add_field_method_get("reach", |lua, _| {
            let reach = {
                let s = state(lua)?;
                let s = s.borrow();
                match s.net.as_ref().filter(|n| n.is_host() && !n.is_closed()) {
                    Some(net) => net.reach(),
                    None => return Ok(Value::Nil),
                }
            };
            let t = lua.create_table()?;
            let errors = lua.create_table()?;
            t.set("asking", reach.asking)?;
            for (name, way) in [("address", reach.router), ("code", reach.server)] {
                match way {
                    Some(Ok(value)) => t.set(name, value)?,
                    Some(Err(why)) => errors.push(why)?,
                    None => {}
                }
            }
            t.set("errors", errors)?;
            Ok(Value::Table(t))
        });
        f.add_field_method_get("port", |lua, _| Ok(state(lua)?.borrow().net.as_ref().map(Net::port)));
        f.add_field_method_get("send_rate", |lua, _| Ok(state(lua)?.borrow().rep.send_rate));
        f.add_field_method_set("send_rate", |lua, _, v: f64| {
            if !(1.0..=120.0).contains(&v) {
                return Err(rt(format!("net.send_rate: states per second, 1 to 120, got {v}")));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.send_rate = v;
            Ok(())
        });
        f.add_field_method_get("bandwidth", |lua, _| Ok(state(lua)?.borrow().rep.bandwidth));
        f.add_field_method_set("bandwidth", |lua, _, v: f64| {
            if !(1024.0..=100_000_000.0).contains(&v) {
                return Err(rt(format!("net.bandwidth: bytes per second per client for replication, 1024 or more, got {v}")));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.bandwidth = v;
            Ok(())
        });
        f.add_field_method_get("relevance", |lua, _| Ok(state(lua)?.borrow().rep.relevance));
        f.add_field_method_set("relevance", |lua, _, v: Option<f64>| {
            if v.is_some_and(|r| !(r > 0.0 && r.is_finite())) {
                return Err(rt("net.relevance: metres (more than 0), or nil for no limit"));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.relevance = v;
            Ok(())
        });
        f.add_field_method_get("interpolation", |lua, _| Ok(state(lua)?.borrow().rep.interpolation));
        f.add_field_method_set("interpolation", |lua, _, v: f64| {
            if !(0.0..=1.0).contains(&v) {
                return Err(rt(format!("net.interpolation: seconds behind the host, 0 to 1, got {v}")));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.interpolation = v;
            Ok(())
        });
        f.add_field_method_get("correction_speed", |lua, _| Ok(state(lua)?.borrow().rep.correction_speed));
        f.add_field_method_set("correction_speed", |lua, _, v: f64| {
            if !(0.0..=1000.0).contains(&v) {
                return Err(rt(format!(
                    "net.correction_speed: metres per second the owner removes a disagreement with the host, 0 (all at once) to 1000, got {v}"
                )));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.correction_speed = v;
            Ok(())
        });
        f.add_field_method_get("view_tick", |lua, _| {
            let s = state(lua)?;
            let s = s.borrow();
            Ok(s.net.as_ref().filter(|n| !n.is_closed() && !n.is_joining()).map(|n| {
                let behind = if n.is_host() { 0.0 } else { s.rep.interpolation * n.tick_rate() };
                (n.tick() - behind).max(0.0)
            }))
        });
        f.add_field_method_get("max_rewind", |lua, _| Ok(state(lua)?.borrow().rep.max_rewind));
        f.add_field_method_set("max_rewind", |lua, _, v: f64| {
            if !(0.0..=2.0).contains(&v) {
                return Err(rt(format!("net.max_rewind: seconds net.rewind may go back, 0 to 2, got {v}")));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.max_rewind = v;
            Ok(())
        });
        f.add_field_method_get("snap_distance", |lua, _| Ok(state(lua)?.borrow().rep.snap_distance));
        f.add_field_method_set("snap_distance", |lua, _, v: f64| {
            if !(0.001..=1000.0).contains(&v) {
                return Err(rt(format!(
                    "net.snap_distance: metres a disagreement is smoothed up to (a bigger one snaps to the host's pose), 0.001 to 1000, got {v}"
                )));
            }
            state(lua)?.try_borrow_mut().map_err(|_| rt("spark: net is busy (nested call)"))?.rep.snap_distance = v;
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("rewind", rewind);
        m.add_function("relayed", |lua, peer: f64| {
            let peer = whole(peer, 1, u32::MAX, "net.relayed: peer")?;
            Ok(state(lua)?.borrow().net.as_ref().is_some_and(|n| n.is_relayed(peer)))
        });
        m.add_function("host", |lua, opts: Option<Table>| {
            check_allowed(lua, "net.host")?;
            let mut cfg = HostConfig {
                port: 7777,
                max_players: 8,
                public: false,
                game: String::new(),
                password: None,
                secret: None,
                migrate: false,
                web: false,
                server: None,
                open_port: false,
            };
            if let Some(t) = &opts {
                check_keys(
                    t,
                    "net.host",
                    &["port", "max_players", "public", "password", "secret", "migrate", "web", "server", "open_port"],
                )?;
                if let Some(p) = t.get::<Option<f64>>("port")? {
                    cfg.port = whole(p, 0, 65535, "net.host: port")? as u16;
                }
                if let Some(n) = t.get::<Option<f64>>("max_players")? {
                    cfg.max_players = whole(n, 1, spark_net::MAX_PLAYERS, "net.host: max_players")?;
                }
                cfg.migrate = t.get::<Option<bool>>("migrate")?.unwrap_or(false);
                cfg.web = t.get::<Option<bool>>("web")?.unwrap_or(false);
                cfg.public = t.get::<Option<bool>>("public")?.unwrap_or(false);
                cfg.password = t.get::<Option<String>>("password")?;
                cfg.secret = t.get::<Option<String>>("secret")?;
                cfg.server = t.get::<Option<String>>("server")?;
                cfg.open_port = t.get::<Option<bool>>("open_port")?.unwrap_or(false);
            }
            let s = state(lua)?;
            let mut s = crate::convert::try_mut(&s, "net")?;
            if s.net.as_ref().is_some_and(|n| !n.is_closed()) {
                return Err(rt("net.host: already hosting or joined; call net.close() first"));
            }
            cfg.game = s.game.clone();
            // `spark serve --port N --public` decides where a dedicated server listens.
            if let Some(serve) = with(lua, |w| Ok(w.serve))? {
                if let Some(p) = serve.port {
                    cfg.port = p;
                }
                cfg.public |= serve.public;
            }
            if !cfg.public && (cfg.server.is_some() || cfg.open_port) {
                return Err(rt("net.host: server and open_port need public = true"));
            }
            // The old (closed) session goes first: in the lab its port is free again.
            s.net = None;
            let net = match &s.lab {
                Some(lab) => lab.host(cfg),
                None => Net::host(cfg),
            }
            .map_err(|e| net_err("net.host", e))?;
            let port = net.port();
            s.session_epoch = s.session_epoch.wrapping_add(1);
            let placeholder = s.rep.placeholder();
            let previous = std::mem::replace(&mut s.rep, placeholder);
            s.net = Some(net);
            drop(s);
            previous.clear_received(lua)?;
            Ok(port)
        });
        m.add_function("join", |lua, (addr, opts): (String, Option<Table>)| {
            check_allowed(lua, "net.join")?;
            let (mut password, mut key, mut server) = (None, None, None);
            if let Some(t) = &opts {
                check_keys(t, "net.join", &["password", "key", "server"])?;
                server = t.get::<Option<String>>("server")?;
                key = t.get::<Option<String>>("key")?;
                password = t.get::<Option<String>>("password")?;
            }
            let s = state(lua)?;
            let mut s = crate::convert::try_mut(&s, "net")?;
            if s.net.as_ref().is_some_and(|n| !n.is_closed()) {
                return Err(rt("net.join: already hosting or joined; call net.close() first"));
            }
            let game = s.game.clone();
            // Returns at once: net.on("join") runs when the host welcomed us, net.on("leave") with the reason when it did not.
            s.net = None;
            let net = match &s.lab {
                Some(lab) => lab.join(&addr, &game, password.as_deref()),
                None => match server {
                    Some(server) => Net::join_code(&addr, &server, &game, password.as_deref()),
                    None if Invite::is_line(&addr) => {
                        let invite = addr.parse::<Invite>().map_err(|()| rt("net.join: this invite is damaged or not complete"))?;
                        Net::join_invite(&invite, &game, password.as_deref())
                    }
                    None => Net::join(&addr, &game, password.as_deref(), key.as_deref()),
                },
            }
            .map_err(|e| net_err("net.join", e))?;
            s.session_epoch = s.session_epoch.wrapping_add(1);
            let placeholder = s.rep.placeholder();
            let previous = std::mem::replace(&mut s.rep, placeholder);
            s.net = Some(net);
            drop(s);
            previous.clear_received(lua)?;
            Ok(())
        });
        m.add_function("send", |lua, (to, name, data, opts): (Value, String, Value, Option<Table>)| {
            let mut channel = Channel::Reliable;
            if let Some(t) = &opts {
                check_keys(t, "net.send", &["channel"])?;
                if let Some(c) = t.get::<Option<String>>("channel")? {
                    channel = Channel::from_name(&c).ok_or_else(|| {
                        rt(format!(
                            "net.send: channel \"{c}\"{}: reliable (default), unreliable or sequenced",
                            hint(&c, &["reliable", "unreliable", "sequenced"])
                        ))
                    })?;
                }
            }
            let target = match &to {
                Value::String(s) if s.to_str().is_ok_and(|s| s == "all") => Target::All,
                Value::Integer(i) if *i > 0 => Target::Peer(*i as u32),
                Value::Number(n) if *n > 0.0 && n.fract() == 0.0 && *n <= f64::from(u32::MAX) => Target::Peer(*n as u32),
                other => return Err(rt(format!("net.send: the first argument is \"all\" or a peer number, got {}", other.type_name()))),
            };
            reserved(&name, "net.send")?;
            let json = crate::save::to_json_for(&data, &format!("net.send(\"{name}\")"), "send")?;
            let s = state(lua)?;
            let mut s = crate::convert::try_mut(&s, "net")?;
            let net = s
                .net
                .as_mut()
                .filter(|n| !n.is_closed() && !n.is_joining())
                .ok_or_else(|| rt("net.send: not connected (net.host, or net.join and wait for net.on(\"join\"))"))?;
            net.send(target, &name, &json, channel).map_err(|e| net_err("net.send", e))
        });
        m.add_function("on", |lua, (name, f): (String, Option<Function>)| {
            if !BUILT_IN.contains(&name.as_str()) {
                spark_net::check_name(&name).map_err(|e| net_err("net.on", e))?;
                reserved(&name, "net.on")?;
            }
            let handlers: Table = lua.named_registry_value(HANDLERS)?;
            handlers.raw_set(name, f)
        });
        m.add_function("replicate", |lua, (obj, opts): (mlua::UserDataRef<crate::types::Obj>, Option<Table>)| {
            let sync = crate::replicate::sync_option(opts.as_ref())?;
            let owner = match opts.as_ref().map(|t| t.get::<Option<f64>>("owner")).transpose()?.flatten() {
                Some(o) => Some(whole(o, 1, u32::MAX, "net.replicate: owner")?),
                None => None,
            };
            let validate = opts.as_ref().map(|t| t.get::<Option<Function>>("validate")).transpose()?.flatten();
            let always = opts.as_ref().map(|t| t.get::<Option<bool>>("always")).transpose()?.flatten().unwrap_or(false);
            let opts = crate::replicate::Options { sync, owner, validate, always };
            let s = state(lua)?;
            let mut st = crate::convert::try_mut(&s, "net")?;
            let State { net, rep, .. } = &mut *st;
            let net = net
                .as_mut()
                .filter(|n| n.is_host() && !n.is_closed())
                .ok_or_else(|| rt("net.replicate: only the host replicates (net.host first)"))?;
            // A leave callback or a kick can be followed by a spawn in this same
            // frame, before host_frame prunes last frame's recipients.
            let peers = net.peers();
            rep.clients.retain(|peer, _| peers.contains(peer));
            crate::replicate::replicate(lua, rep, net, &obj, opts)
        });
        m.add_function("owner", |lua, obj: mlua::UserDataRef<crate::types::Obj>| {
            let s = state(lua)?;
            let st = s.borrow();
            Ok(crate::replicate::owner(&st.rep, obj.0))
        });
        m.add_function("prediction", |lua, obj: mlua::UserDataRef<crate::types::Obj>| {
            let info = {
                let st = state(lua)?;
                let st = st.borrow();
                crate::replicate::prediction(&st.rep, obj.0)
            };
            let Some(info) = info else { return Ok(Value::Nil) };
            let t = lua.create_table()?;
            t.set("sequence", f64::from(info.sequence))?;
            t.set("pending", info.pending as i64)?;
            t.set("error", f64::from(info.error))?;
            t.set("position", vv(info.position))?;
            Ok(Value::Table(t))
        });
        m.add_function("correct", |lua, obj: mlua::UserDataRef<crate::types::Obj>| {
            let s = state(lua)?;
            let mut st = crate::convert::try_mut(&s, "net")?;
            let State { net, rep, .. } = &mut *st;
            let net = net.as_mut().filter(|n| n.is_host() && !n.is_closed()).ok_or_else(|| rt("net.correct: only the host corrects"))?;
            crate::replicate::correct(lua, rep, net, obj.0)
        });
        m.add_function("rpc", |lua, (obj, method, args): (mlua::UserDataRef<crate::types::Obj>, String, mlua::Variadic<Value>)| {
            if !method.starts_with("rpc_") {
                return Err(rt(format!("net.rpc: \"{method}\" must start with rpc_ (only rpc_ methods can be called over the network)")));
            }
            if crate::object_scripts::method(lua, obj.0, &method)?.is_none() {
                return Err(rt(format!("net.rpc: the object's script has no method \"{method}\"")));
            }
            let a = crate::replicate::rpc_args(&args)?;
            let s = state(lua)?;
            let mut st = crate::convert::try_mut(&s, "net")?;
            let State { net, rep, .. } = &mut *st;
            let node = crate::replicate::node_of(lua, rep, obj.0)?
                .ok_or_else(|| rt("net.rpc: the object is not replicated (net.replicate it on the host)"))?;
            let net = net.as_mut().filter(|n| !n.is_closed() && !n.is_joining()).ok_or_else(|| rt("net.rpc: not connected"))?;
            // The host calls it on every client; a client on the host.
            net.send(
                Target::All,
                crate::replicate::RPC,
                &serde_json::json!({ "node": node.as_str(), "m": method, "a": a }),
                Channel::Reliable,
            )
            .map_err(|e| net_err("net.rpc", e))
        });
        m.add_function("replicated", |lua, obj: mlua::UserDataRef<crate::types::Obj>| {
            Ok(crate::replicate::is_replicated(&state(lua)?.borrow().rep, obj.0))
        });
        m.add_function("peers", |lua, ()| Ok(state(lua)?.borrow().net.as_ref().map(Net::peers).unwrap_or_default()));
        m.add_function("kick", |lua, peer: f64| {
            let s = state(lua)?;
            let mut s = crate::convert::try_mut(&s, "net")?;
            let net = s.net.as_mut().ok_or_else(|| rt("net.kick: not hosting"))?;
            net.kick(whole(peer, 1, u32::MAX, "net.kick: peer")?).map_err(|e| net_err("net.kick", e))
        });
        m.add_function("close", |lua, opts: Option<Table>| {
            let mut migrate = true;
            if let Some(t) = &opts {
                check_keys(t, "net.close", &["migrate"])?;
                migrate = t.get::<Option<bool>>("migrate")?.unwrap_or(true);
            }
            let s = state(lua)?;
            let mut s = crate::convert::try_mut(&s, "net")?;
            s.session_epoch = s.session_epoch.wrapping_add(1);
            let placeholder = s.rep.placeholder();
            let previous = std::mem::replace(&mut s.rep, placeholder);
            let net = s.net.take();
            drop(s);
            if let Some(mut n) = net {
                if migrate { n.close() } else { n.finish() }
            }
            previous.clear_received(lua)
        });
        m.add_function("new_secret", |_, ()| Ok(spark_net::new_secret()));
        m.add_function("stats", |lua, peer: f64| {
            let peer = whole(peer, 1, u32::MAX, "net.stats: peer")?;
            let st = state(lua)?.borrow().net.as_ref().and_then(|n| n.stats(peer));
            let Some(st) = st else { return Ok(Value::Nil) };
            let t = lua.create_table()?;
            t.set("rtt", st.rtt.as_secs_f64())?;
            t.set("loss", f64::from(st.loss))?;
            t.set("bytes_sent", st.bytes_sent as f64)?;
            t.set("bytes_received", st.bytes_received as f64)?;
            Ok(Value::Table(t))
        });
        m.add_meta_method(MetaMethod::Index, |_, _, k: String| -> LuaResult<Value> {
            let known = [
                "id",
                "is_host",
                "dedicated",
                "connected",
                "joining",
                "reconnecting",
                "tick",
                "port",
                "host_key",
                "invite",
                "reach",
                "relayed",
                "new_secret",
                "host",
                "join",
                "send",
                "on",
                "peers",
                "kick",
                "close",
                "stats",
                "correction_speed",
                "snap_distance",
                "send_rate",
                "bandwidth",
                "relevance",
                "interpolation",
                "view_tick",
                "max_rewind",
                "rewind",
                "prediction",
                "replicate",
                "replicated",
                "owner",
                "correct",
                "rpc",
            ];
            Err(rt(format!("net has no member '{k}'{}", hint(&k, &known))))
        });
    }
}

/// `net.rewind(peer, fn, { tick = })`: runs `fn` while every replicated object stands where `peer` saw it when it sent
/// the message that is being handled. Returns what `fn` returned.
fn rewind(lua: &Lua, (peer, f, opts): (f64, Function, Option<Table>)) -> LuaResult<mlua::MultiValue> {
    let peer = whole(peer, 1, u32::MAX, "net.rewind: peer")?;
    let mut tick = None;
    if let Some(t) = &opts {
        check_keys(t, "net.rewind", &["tick"])?;
        tick = t.get::<Option<f64>>("tick")?.filter(|t| t.is_finite());
    }
    let places = {
        let s = state(lua)?;
        let s = s.borrow();
        let net = s.net.as_ref().filter(|n| n.is_host() && !n.is_closed()).ok_or_else(|| rt("net.rewind: only the host rewinds"))?;
        if peer == spark_net::HOST || net.is_gone(peer) {
            // The host sees the present. For someone who left with this message it will do too.
            Vec::new()
        } else {
            let link = net.stats(peer).ok_or_else(|| rt(format!("net.rewind: no player {peer} (players: {:?})", net.peers())))?;
            let (now, rate) = (net.tick(), net.tick_rate());
            // Half a round trip for the message, and the client shows others `interpolation` seconds late.
            let guess = now - (link.rtt.as_secs_f64() * 0.5 + s.rep.interpolation) * rate;
            // A client may say what it saw, but not reach further back than the game allows.
            let at = tick.unwrap_or(guess).clamp(now - s.rep.max_rewind * rate, now);
            crate::replicate::past_places(lua, &s.rep, peer, at)?
        }
    };
    let past = with(lua, |w| spark_core::rewind::rewind(w, &places).map_err(|e| rt(format!("net.rewind: {e}"))))?;
    let result = f.call(());
    with(lua, |w| {
        spark_core::rewind::restore(w, past);
        Ok(())
    })?;
    result
}

/// What a handler of the game made of a message. On a host, data of one player must not stop the match for everyone, so a
/// failure is reported and the game goes on. A test still fails, and so does a client: there it is the host's data.
fn from_player(lua: &Lua, from: u32, name: &str, result: LuaResult<()>) -> LuaResult<()> {
    let Err(e) = result else { return Ok(()) };
    let e = e.context(format!("in net.on(\"{name}\")"));
    {
        let s = state(lua)?;
        let s = s.borrow();
        if !s.net.as_ref().is_some_and(Net::is_host) || s.lab.is_some() {
            return Err(e);
        }
    }
    complain(lua, from, &e.to_string())
}

/// Reports what is wrong with the messages of a player.
fn complain(lua: &Lua, from: u32, why: &str) -> LuaResult<()> {
    let s = state(lua)?;
    let mut s = crate::convert::try_mut(&s, "net")?;
    let count = s.failures.entry(from).or_insert(0);
    *count += 1;
    // A player that sends nonsense every frame must not fill the log either.
    if count.is_power_of_two() {
        log::error!("net: a message of player {from} failed ({count} so far), the game goes on: {why}");
    }
    Ok(())
}

/// Names that start with `spark:` belong to the engine (replication).
fn reserved(name: &str, what: &str) -> LuaResult<()> {
    if name.starts_with("spark:") {
        return Err(rt(format!("{what}: names that start with \"spark:\" belong to the engine; choose another name")));
    }
    Ok(())
}

/// " (did you mean 'x'?)" or nothing.
fn hint(name: &str, known: &[&str]) -> String {
    crate::names::suggest(name, known.iter().copied()).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default()
}

/// A whole number from `lo` to `hi`.
fn whole(v: f64, lo: u32, hi: u32, what: &str) -> LuaResult<u32> {
    if v.fract() == 0.0 && v >= f64::from(lo) && v <= f64::from(hi) {
        Ok(v as u32)
    } else {
        Err(rt(format!("{what}: a whole number from {lo} to {hi}, got {v}")))
    }
}

/// Unknown option keys are errors with a suggestion.
fn check_keys(t: &Table, what: &str, allowed: &[&str]) -> LuaResult<()> {
    crate::convert::check_table_keys(t, what, allowed)
}

/// The name clients must match: `title` of game.toml, else the name of the game folder.
fn game_name(root: &std::path::Path) -> String {
    let title = spark_core::vfs::read_string(&root.join("game.toml"))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| t.get("title").and_then(|v| v.as_str()).map(str::to_string));
    title.unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "game".into()))
}

/// Turns `net.host` / `net.join` on or off (the editor's frozen preview), and puts them on an in-process network.
pub(crate) fn configure(lua: &Lua, on: bool, lab: Option<spark_net::NetLab>) {
    if let Some(s) = lua.app_data_ref::<RefCell<State>>()
        && let Ok(mut s) = s.try_borrow_mut()
    {
        s.allowed = on;
        s.lab = lab;
    }
}

fn check_allowed(lua: &Lua, what: &str) -> LuaResult<()> {
    if state(lua)?.borrow().allowed {
        Ok(())
    } else {
        Err(rt(format!("{what}: no network in the editor's preview (press Play to run the game)")))
    }
}

/// Installs `net`.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let game = with(lua, |w| Ok(game_name(&w.assets.root)))?;
    lua.set_app_data(RefCell::new(State {
        net: None,
        allowed: true,
        game,
        rep: crate::replicate::Replication::new(),
        lab: None,
        ..Default::default()
    }));
    lua.set_named_registry_value(HANDLERS, lua.create_table()?)?;
    g.set("net", NetRef)
}

/// Hands what arrived to the handlers of `net.on`. A message nobody handles is dropped with a one-time warning.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    let Some(s) = lua.app_data_ref::<RefCell<State>>() else { return Ok(()) };
    if s.borrow().net.is_none() {
        // Hearing oneself needs no session.
        return crate::voice::frame(lua);
    }
    // The host's tick is its count of fixed steps (game time / fixed_dt).
    let (tick, rate) = with(lua, |w| {
        let dt = f64::from(w.time.fixed_dt.max(1e-4));
        Ok(((w.time.elapsed / dt) as u64, 1.0 / dt))
    })?;
    let epoch = s.borrow().session_epoch;
    let events = match crate::convert::try_mut(&s, "net")?.net.as_mut() {
        Some(n) => {
            n.set_tick(tick, rate);
            n.poll()
        }
        None => return Ok(()),
    };
    drop(s);
    let handlers: Table = lua.named_registry_value(HANDLERS)?;
    for e in events {
        if session_epoch(lua)? != epoch {
            break;
        }
        match e {
            // Replication (spawns, states, despawns): only from the host, never seen by the game's handlers.
            Event::Message { from, name, data, .. } if name.starts_with("spark:") => {
                let s = state(lua)?;
                let (is_host, me) = s.borrow().net.as_ref().map(|n| (n.is_host(), n.id())).unwrap_or((false, 0));
                let (mut rep, epoch) = take_rep(&s);
                drop(s);
                let r = if name == crate::replicate::RPC {
                    match crate::replicate::run_rpc(lua, &rep, from, &data) {
                        Ok(Some(why)) => {
                            restore_rep(lua, rep, epoch)?;
                            complain(lua, from, &why)?;
                            continue;
                        }
                        r => r.map(|_| ()),
                    }
                } else if !is_host && from == spark_net::HOST {
                    crate::replicate::client_message(lua, &mut rep, &name, &data, me)
                } else {
                    Ok(())
                };
                restore_rep(lua, rep, epoch)?;
                r?;
            }
            Event::Raw { from, bytes, .. } if bytes.first() == Some(&spark_net::voice::TAG) => crate::voice::received(lua, from, bytes)?,
            Event::Raw { from, bytes, .. } => {
                let s = state(lua)?;
                let is_host = s.borrow().net.as_ref().is_some_and(Net::is_host);
                if is_host {
                    drop(s);
                    owner_moves(lua, from, &bytes, epoch)?;
                    continue;
                }
                if from != spark_net::HOST {
                    continue;
                }
                let (mut rep, epoch) = take_rep(&s);
                drop(s);
                let r = crate::replicate::client_states(lua, &mut rep, &bytes);
                restore_rep(lua, rep, epoch)?;
                r?;
            }
            Event::Join(peer) => {
                if let Some(f) = handlers.raw_get::<Option<Function>>("join")? {
                    crate::debugger::call::<()>(lua, &f, peer).map_err(|e| e.context("in net.on(\"join\")"))?;
                }
            }
            Event::Migrate(player) => {
                let s = state(lua)?;
                let (is_host, rate) = s.borrow().net.as_ref().map_or((false, 60.0), |n| (n.is_host(), n.tick_rate()));
                let (mut rep, epoch) = take_rep(&s);
                drop(s);
                let r = if is_host {
                    crate::replicate::take_over(lua, &mut rep, player, rate)
                } else {
                    crate::replicate::expect_host(&mut rep);
                    Ok(())
                };
                restore_rep(lua, rep, epoch)?;
                r?;
                crate::convert::try_mut(&*state(lua)?, "net")?.failures.clear();
                crate::voice::gone(lua, player)?;
                crate::voice::gone(lua, spark_net::HOST)?;
                if let Some(f) = handlers.raw_get::<Option<Function>>("migrate")? {
                    crate::debugger::call::<()>(lua, &f, player).map_err(|e| e.context("in net.on(\"migrate\")"))?;
                }
            }
            Event::Leave(peer, reason) => {
                let previous = {
                    let s = state(lua)?;
                    let mut st = crate::convert::try_mut(&s, "net")?;
                    if peer == spark_net::HOST && st.net.as_ref().is_some_and(|n| !n.is_host() && n.is_closed()) {
                        st.session_epoch = st.session_epoch.wrapping_add(1);
                        let placeholder = st.rep.placeholder();
                        Some(std::mem::replace(&mut st.rep, placeholder))
                    } else {
                        None
                    }
                };
                if let Some(rep) = previous {
                    rep.clear_received(lua)?;
                }
                crate::convert::try_mut(&*state(lua)?, "net")?.failures.remove(&peer);
                crate::voice::gone(lua, peer)?;
                if let Some(f) = handlers.raw_get::<Option<Function>>("leave")? {
                    crate::debugger::call::<()>(lua, &f, (peer, reason)).map_err(|e| e.context("in net.on(\"leave\")"))?;
                }
            }
            Event::Message { from, name, data, .. } => match handlers.raw_get::<Option<Function>>(name.as_str())? {
                Some(f) => {
                    let result = crate::save::json_to_lua(lua, &data).and_then(|value| crate::debugger::call::<()>(lua, &f, (from, value)));
                    from_player(lua, from, &name, result)?;
                }
                None => {
                    let s = state(lua)?;
                    let mut st = crate::convert::try_mut(&s, "net")?;
                    if st.unhandled.len() < MAX_UNHANDLED && st.unhandled.insert(name.clone()) {
                        log::warn!("net: a '{name}' message from peer {from} has no net.on(\"{name}\", ...) handler (reported once)");
                    }
                }
            },
        }
    }
    crate::voice::frame(lua)?;
    replication_frame(lua)?;
    overlay(lua)
}

/// Whether this is the host, and the players a voice can go to. `None`: no session.
pub(crate) fn voices(lua: &Lua) -> LuaResult<Option<(bool, Vec<u32>)>> {
    let s = state(lua)?;
    let s = s.borrow();
    Ok(s.net.as_ref().filter(|n| !n.is_closed() && !n.is_joining()).map(|n| (n.is_host(), n.peers())))
}

pub(crate) fn send_voice(lua: &Lua, to: u32, packet: &[u8]) -> LuaResult<()> {
    let s = state(lua)?;
    let mut s = crate::convert::try_mut(&s, "net")?;
    if let Some(net) = &mut s.net {
        // Not said is better than an error in the middle of a sentence.
        let _ = net.send_raw(to, packet, Channel::Unreliable);
    }
    Ok(())
}

/// Host: the moves an owner sent. `validate` is game code and may use `net`, so nothing is borrowed while it runs.
fn owner_moves(lua: &Lua, from: u32, bytes: &[u8], epoch: u64) -> LuaResult<()> {
    let moves = crate::replicate::prepare_owned(lua, &mut crate::convert::try_mut(&*state(lua)?, "net")?.rep, from, bytes)?;
    for m in moves {
        let ok = match &m.validate {
            // A broken validate refuses (and is reported), it never lets a move through.
            // Like obj.rotation: Euler angles in radians.
            Some(f) => match crate::debugger::call::<Value>(lua, f, (from, vv(m.pos), vv(euler(m.rot)))) {
                Ok(v) => !matches!(v, Value::Boolean(false) | Value::Nil),
                Err(e) => {
                    log::error!("net.replicate validate: {e}");
                    false
                }
            },
            None => true,
        };
        if session_epoch(lua)? != epoch {
            return Ok(());
        }
        let s = state(lua)?;
        let mut st = crate::convert::try_mut(&s, "net")?;
        let State { net, rep, .. } = &mut *st;
        // `validate` may have destroyed the object or taken it away from the player.
        if crate::replicate::owner(rep, m.oid) != Some(from) {
            continue;
        }
        if ok {
            crate::replicate::take_move(lua, &m)?;
        } else if let Some(net) = net.as_mut() {
            crate::replicate::correct(lua, rep, net, m.oid)?;
        }
    }
    Ok(())
}

/// Takes the replication state out (game code is about to run), leaving a placeholder with the same settings.
fn take_rep(s: &RefCell<State>) -> (crate::replicate::Replication, u64) {
    let Ok(mut st) = s.try_borrow_mut() else {
        return (crate::replicate::Replication::default(), 0);
    };
    let placeholder = st.rep.placeholder();
    let epoch = st.session_epoch;
    (std::mem::replace(&mut st.rep, placeholder), epoch)
}

/// Puts the replication state back after a step that ran game code (scripts of spawned or destroyed objects).
fn restore_rep(lua: &Lua, mut rep: crate::replicate::Replication, epoch: u64) -> LuaResult<()> {
    let s = state(lua)?;
    let mut st = crate::convert::try_mut(&s, "net")?;
    // Settings changed meanwhile (by that game code) win.
    if st.session_epoch == epoch {
        rep.take_settings(&st.rep);
        st.rep = rep;
        return Ok(());
    }
    drop(st);
    rep.clear_received(lua)
}

/// Host: send spawns, despawns and states. Client: move replicated objects to where the host had them.
fn replication_frame(lua: &Lua) -> LuaResult<()> {
    let s = state(lua)?;
    let mut st = crate::convert::try_mut(&s, "net")?;
    let State { net, rep, .. } = &mut *st;
    let Some(n) = net.as_mut().filter(|n| !n.is_closed()) else { return Ok(()) };
    if n.is_host() {
        return crate::replicate::host_frame(lua, rep, n);
    }
    if n.is_joining() {
        return Ok(());
    }
    let (tick, rate) = (n.tick(), n.tick_rate());
    crate::replicate::client_send_owned(lua, rep, n)?;
    crate::replicate::client_frame(lua, rep, tick, rate)
}

/// The network section of the debug overlay (F1): role, tick, and per peer the round trip, loss and bytes per second
/// both ways (measured over the last second).
fn overlay(lua: &Lua) -> LuaResult<()> {
    if !with(lua, |w| Ok(w.debug.enabled()))? {
        return Ok(());
    }
    let s = state(lua)?;
    let mut st = crate::convert::try_mut(&s, "net")?;
    let State { net, counters, rates_at, rates, rep, .. } = &mut *st;
    let Some(n) = net.as_ref().filter(|n| !n.is_closed()) else { return Ok(()) };
    let now = spark_core::clock::Instant::now();
    let peers = n.peers();
    let due = rates_at.is_none_or(|t| now.duration_since(t).as_secs_f64() >= 1.0);
    if due {
        let secs = rates_at.map_or(1.0, |t| now.duration_since(t).as_secs_f64().max(1e-3));
        rates.clear();
        for &p in &peers {
            let Some(l) = n.stats(p) else { continue };
            let (rx, tx) = counters.get(&p).copied().unwrap_or((l.bytes_received, l.bytes_sent));
            rates.insert(p, ((l.bytes_received.saturating_sub(rx)) as f64 / secs, (l.bytes_sent.saturating_sub(tx)) as f64 / secs));
            counters.insert(p, (l.bytes_received, l.bytes_sent));
        }
        counters.retain(|p, _| peers.contains(p));
        *rates_at = Some(now);
    }
    let role = if n.is_host() {
        format!("host :{}", n.port())
    } else if n.is_joining() {
        "joining".into()
    } else if n.is_reconnecting() {
        "reconnecting".into()
    } else {
        "client".into()
    };
    let mut lines =
        vec![format!("net: {role}, player {}, tick {:.0}, {} peer(s), {} replicated", n.id(), n.tick(), peers.len(), rep.len())];
    for p in peers {
        let Some(l) = n.stats(p) else { continue };
        let (rx, tx) = rates.get(&p).copied().unwrap_or_default();
        lines.push(format!(
            "  peer {p}: rtt {:.0} ms, loss {:.1}%, in {:.1} KiB/s, out {:.1} KiB/s",
            l.rtt.as_secs_f64() * 1000.0,
            l.loss * 100.0,
            rx / 1024.0,
            tx / 1024.0
        ));
    }
    drop(st);
    with(lua, |w| {
        let cyan = spark_core::Color::rgb(0.5, 0.9, 1.0);
        for l in lines {
            w.debug.add_line(l, cyan);
        }
        Ok(())
    })
}
