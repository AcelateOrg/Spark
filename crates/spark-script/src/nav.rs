//! `nav`: bake a layered grid or polygon mesh; query it or let objects follow its routes.

use mlua::{Function, Lua, Table, Value};
use spark_core::nav::{self, NavArea, NavLink, NavMode, NavSpec, Obstacle};

use crate::convert::*;
use crate::types::Obj;

/// Named registry table: link handle -> the script's `on_traverse` function.
const LINK_CALLBACKS: &str = "spark.nav.link_callbacks";

fn object(v: &Value, what: &str) -> LuaResult<spark_core::ObjectId> {
    crate::types::to_parent(v, what)?.ok_or_else(|| rt(format!("{what}: expected an object")))
}

fn mode(w: &spark_core::World, mode: Option<&str>) -> LuaResult<NavMode> {
    let nav = w.nav();
    match mode {
        None | Some("") => Ok(nav.mode()),
        Some("grid") => Ok(NavMode::Grid),
        Some("mesh") => Ok(NavMode::Mesh),
        Some(s) => nav.named(s).ok_or_else(|| {
            let names: Vec<_> = nav.names().collect();
            rt(format!("nav: expected 'grid', 'mesh' or the name of a baked surface ({}), got '{s}'", names.join(", ")))
        }),
    }
}

fn check_keys(t: &Table, keys: &[&str], what: &str) -> LuaResult<()> {
    crate::convert::check_table_keys(t, what, keys)
}

fn area(t: Table) -> LuaResult<NavArea> {
    let at = "nav.bake_mesh: area";
    check_keys(&t, &["name", "min", "max", "cost"], at)?;
    Ok(NavArea {
        name: to_str(&t.get("name")?, at)?,
        min: to_vec3(&t.get("min")?, at)?,
        max: to_vec3(&t.get("max")?, at)?,
        cost: t.get::<ONum>("cost")?.0.unwrap_or(1.0),
    })
}

fn link(t: Table) -> LuaResult<NavLink> {
    let at = "nav.bake_mesh: link";
    check_keys(&t, &["from", "to", "bidirectional", "cost"], at)?;
    Ok(NavLink {
        from: to_vec3(&t.get("from")?, at)?,
        to: to_vec3(&t.get("to")?, at)?,
        bidirectional: match t.get::<Value>("bidirectional")? {
            Value::Nil => true,
            v => to_bool(&v, at)?,
        },
        cost: t.get::<ONum>("cost")?.0.unwrap_or(1.0),
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Surface {
    Grid,
    Mesh,
    /// A large grid, tile by tile.
    World,
}

fn bake_surface(lua: &Lua, opts: Table, kind: Surface) -> LuaResult<usize> {
    let mesh = kind == Surface::Mesh;
    let (mut wait, mut speed) = (false, 2);
    let mut s = NavSpec::default();
    let mut called = String::new();
    let (mut areas, mut links) = (Vec::new(), Vec::new());
    let name = match kind {
        Surface::Grid => "nav.bake",
        Surface::Mesh => "nav.bake_mesh",
        Surface::World => "nav.world",
    };
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("{name}: {k}");
        match k.as_str() {
            "min" => s.min = to_vec3(&v, &at)?,
            "max" => s.max = to_vec3(&v, &at)?,
            "cell" => s.cell = positive(to_num(&v, &at)?, &at)?,
            "radius" => s.radius = positive(to_num(&v, &at)?, &at)?,
            "height" => s.height = positive(to_num(&v, &at)?, &at)?,
            "step" => s.step = non_negative(to_num(&v, &at)?, &at)?,
            "slope" => s.slope = radians(to_num(&v, &at)?, std::f32::consts::FRAC_PI_2, &at)?,
            "name" => {
                called = to_str(&v, &at)?;
                if matches!(called.as_str(), "" | "grid" | "mesh") {
                    return Err(rt(format!("{at}: '{called}' is taken by the main surface")));
                }
            }
            "ignore" => s.query.ignore = crate::types::to_parent(&v, &at)?,
            "layers" => match &v {
                Value::Table(l) => s.query.layers = l.clone().sequence_values::<String>().collect::<LuaResult<_>>()?,
                v => s.query.layers = vec![to_str(v, &at)?],
            },
            "wait" if kind == Surface::World => wait = to_bool(&v, &at)?,
            "speed" if kind == Surface::World => speed = whole_in_range(positive(to_num(&v, &at)?, &at)? as u32, 1, 256, &at)? as usize,
            "areas" | "links" if mesh => {
                let Value::Table(t) = v else { return Err(rt(format!("{at}: expected a list"))) };
                let max = if k == "areas" { 128 } else { 4096 };
                if t.raw_len() > max {
                    return Err(rt(format!("{at}: at most {max} entries")));
                }
                for item in t.sequence_values::<Table>() {
                    if k == "areas" {
                        areas.push(area(item?)?);
                    } else {
                        links.push(link(item?)?);
                    }
                }
            }
            _ => {
                let extra = match kind {
                    Surface::Grid => "",
                    Surface::Mesh => ", areas, links",
                    Surface::World => ", wait, speed",
                };
                return Err(rt(format!(
                    "{name}: unknown option '{k}' (allowed: min, max, cell, radius, height, step, slope, ignore, layers, name{extra})"
                )));
            }
        }
    }
    with(lua, |w| {
        let sheet = w.nav_mut().sheet(&called).map_err(rt)?;
        w.nav_mut().swap(sheet);
        w.nav_mut().wider = if sheet == 0 { 0.0 } else { (s.radius - NavSpec::default().radius).max(0.0) };
        // Large bakes are engine work, not a script that hangs.
        let baked = if kind == Surface::World {
            crate::untimed(|| nav::bake_world(w, &s, speed, wait)).map_err(rt)
        } else if mesh {
            crate::untimed(|| nav::bake_mesh(w, &s, &areas, &links)).map_err(rt).map(|mesh| {
                let n = mesh.polygons().len();
                w.nav_mut().set_mesh(mesh);
                n
            })
        } else {
            crate::untimed(|| nav::bake(w, &s)).map_err(rt).map(|grid| {
                let n = grid.len();
                w.nav_mut().set_grid(grid);
                n
            })
        };
        w.nav_mut().swap(sheet);
        baked
    })
}

/// `nav.obstacle(obj, opts)`: the object is steered around, and with `carve` it cuts the surface.
fn obstacle(lua: &Lua, obj: Value, opts: Option<Table>) -> LuaResult<bool> {
    let id = object(&obj, "nav.obstacle")?;
    let (mut carve, mut radius) = (None, None);
    if let Some(t) = opts {
        check_keys(&t, &["carve", "radius", "pad"], "nav.obstacle")?;
        for pair in t.pairs::<String, Value>() {
            let (k, v) = pair?;
            let at = format!("nav.obstacle: {k}");
            match k.as_str() {
                "carve" => carve = Some(to_bool(&v, &at)?),
                // `pad` is the older spelling of the same clearance.
                "radius" | "pad" => radius = Some(non_negative(to_num(&v, &at)?, &at)?),
                _ => return Err(rt(format!("nav.obstacle: unknown option '{k}' (allowed: carve, radius, pad)"))),
            }
        }
    }
    with(lua, |w| {
        let authored = w.scene.get(id).ok_or_else(dead)?.nav_obstacle.as_ref();
        let spec = Obstacle {
            carve: carve.unwrap_or(authored.is_some_and(|o| o.carve)),
            radius: radius.unwrap_or(authored.map_or(0.0, |o| o.radius)),
        };
        w.nav_mut().obstacle(id, spec);
        Ok(true)
    })
}

fn runtime_link(lua: &Lua, from: Value, to: Value, opts: Option<Table>) -> LuaResult<u32> {
    let (mut bidirectional, mut cost) = (true, 1.0);
    let mut callback: Option<Function> = None;
    if let Some(t) = opts {
        check_keys(&t, &["bidirectional", "cost", "on_traverse"], "nav.link")?;
        for pair in t.pairs::<String, Value>() {
            let (k, v) = pair?;
            let at = format!("nav.link: {k}");
            match k.as_str() {
                "bidirectional" => bidirectional = to_bool(&v, &at)?,
                "cost" => cost = to_num(&v, &at)?,
                "on_traverse" => {
                    let Value::Function(f) = v else { return Err(rt(format!("{at}: expected a function"))) };
                    callback = Some(f);
                }
                _ => return Err(rt(format!("nav.link: unknown option '{k}' (allowed: bidirectional, cost, on_traverse)"))),
            }
        }
    }
    let (id, callback) = with(lua, |w| {
        let link = NavLink { from: to_point(w, &from, "nav.link: from")?, to: to_point(w, &to, "nav.link: to")?, bidirectional, cost };
        let id = w.nav_mut().add_link(link).map_err(rt)?;
        Ok((id, callback))
    })?;
    if let Some(f) = callback {
        let callbacks: Table = lua.named_registry_value(LINK_CALLBACKS)?;
        callbacks.raw_set(id, f)?;
    }
    Ok(id)
}

/// Delivers the link traversals of the last navigation step: `on_traverse(object, link)`.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    let events = with(lua, |w| Ok(w.nav_mut().take_traversals()))?;
    if events.is_empty() {
        return Ok(());
    }
    let callbacks: Table = lua.named_registry_value(LINK_CALLBACKS)?;
    for event in events {
        // The agent may have been destroyed in the frame between crossing and this dispatch.
        if !with(lua, |w| Ok(w.scene.contains(event.agent)))? {
            continue;
        }
        if let Some(f) = callbacks.get::<Option<Function>>(event.link)? {
            crate::debugger::call::<()>(lua, &f, (Obj(event.agent), event.link))?;
        }
    }
    Ok(())
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_named_registry_value(LINK_CALLBACKS, lua.create_table()?)?;
    let t = lua.create_table()?;
    t.set("bake", lua.create_function(|lua, opts: Table| bake_surface(lua, opts, Surface::Grid))?)?;
    t.set("bake_mesh", lua.create_function(|lua, opts: Table| bake_surface(lua, opts, Surface::Mesh))?)?;
    t.set("world", lua.create_function(|lua, opts: Table| bake_surface(lua, opts, Surface::World))?)?;
    t.set("ready", lua.create_function(|lua, ()| with(lua, |w| Ok(nav::ready(w))))?)?;
    t.set(
        "refresh",
        lua.create_function(|lua, (min, max): (Value, Value)| {
            with(lua, |w| {
                let (a, b) = (to_point(w, &min, "nav.refresh: min")?, to_point(w, &max, "nav.refresh: max")?);
                Ok(nav::refresh(w, a.min(b), a.max(b)))
            })
        })?,
    )?;
    t.set(
        "polygons",
        lua.create_function(|lua, (first, count): (Option<usize>, Option<usize>)| {
            let first = first.unwrap_or(1).checked_sub(1).ok_or_else(|| rt("nav.polygons: first is 1-based"))?;
            let count = count.unwrap_or(1024).min(4096);
            with(lua, |w| {
                let mut out = Vec::new();
                if let Some(m) = w.nav().mesh() {
                    for &p in m.polygons().iter().skip(first).take(count) {
                        let info = lua.create_table()?;
                        info.set("vertices", lua.create_sequence_from(p.vertices().map(vv))?)?;
                        info.set("area", m.area_name(p))?;
                        out.push(info);
                    }
                }
                lua.create_sequence_from(out)
            })
        })?,
    )?;
    t.set(
        "path",
        lua.create_function(|lua, (from, to, surface): (Value, Value, Option<String>)| {
            with(lua, |w| {
                let (a, b) = (to_point(w, &from, "nav.path: from")?, to_point(w, &to, "nav.path: to")?);
                Ok(w.nav().path(a, b, mode(w, surface.as_deref())?).map(|p| p.into_iter().map(vv).collect::<Vec<_>>()))
            })
        })?,
    )?;
    t.set(
        "nearest",
        lua.create_function(|lua, (p, ONum(reach), surface): (Value, ONum, Option<String>)| {
            with(lua, |w| {
                let p = to_point(w, &p, "nav.nearest")?;
                Ok(w.nav().nearest(p, reach.unwrap_or(5.0).clamp(0.0, 100.0), mode(w, surface.as_deref())?).map(vv))
            })
        })?,
    )?;
    t.set(
        "go",
        lua.create_function(|lua, (obj, to, opts): (Value, Value, Option<Table>)| {
            let id = object(&obj, "nav.go")?;
            let (mut speed, mut radius, mut stop, mut turn, mut priority) = (None, None, None, None, None);
            let mut surface = None;
            for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (k, v) = pair?;
                let at = format!("nav.go: {k}");
                match k.as_str() {
                    "speed" | "max_speed" => speed = Some(positive(to_num(&v, &at)?, &at)?),
                    "radius" => radius = Some(non_negative(to_num(&v, &at)?, &at)?),
                    "stop" => stop = Some(non_negative(to_num(&v, &at)?, &at)?),
                    "turn" => turn = Some(to_bool(&v, &at)?),
                    "avoidance_priority" => priority = Some(to_num(&v, &at)?),
                    "mode" | "surface" => surface = Some(to_str(&v, &at)?),
                    _ => {
                        return Err(rt(format!(
                            "nav.go: unknown option '{k}' (allowed: speed, max_speed, radius, stop, turn, avoidance_priority, mode, surface)"
                        )));
                    }
                }
            }
            with(lua, |w| {
                // Explicit arguments (including false and zero) override just their own field.
                // An object without the component keeps the original Luau defaults.
                let authored = w.scene.get(id).ok_or_else(dead)?.nav_agent.as_ref();
                let speed = speed.unwrap_or(authored.map_or(3.0, |a| a.speed));
                let radius = radius.unwrap_or(authored.map_or(0.4, |a| a.radius));
                let stop = stop.unwrap_or(authored.map_or(0.1, |a| a.stop));
                let turn = turn.unwrap_or(authored.is_none_or(|a| a.turn));
                let priority = priority.unwrap_or(authored.map_or(0.5, |a| a.priority));
                let to = to_point(w, &to, "nav.go: target")?;
                let surface = surface.or_else(|| w.scene[id].nav_agent.as_ref().map(|a| a.surface.clone()));
                let mode = mode(w, surface.as_deref())?;
                Ok(nav::go_on(w, id, to, speed, radius, stop, turn, mode, priority))
            })
        })?,
    )?;
    t.set(
        "route",
        lua.create_function(|lua, obj: Value| {
            let id = object(&obj, "nav.route")?;
            with(lua, |w| Ok(w.nav().agent(id).map(|a| a.ahead().iter().copied().map(vv).collect::<Vec<_>>())))
        })?,
    )?;
    t.set(
        "stop",
        lua.create_function(|lua, obj: Value| {
            let id = object(&obj, "nav.stop")?;
            with(lua, |w| Ok(w.nav_mut().stop(id)))
        })?,
    )?;
    t.set(
        "arrived",
        lua.create_function(|lua, obj: Value| {
            let id = object(&obj, "nav.arrived")?;
            with(lua, |w| Ok(w.nav().agent(id).is_some_and(|a| a.arrived())))
        })?,
    )?;
    t.set(
        "walking",
        lua.create_function(|lua, obj: Value| {
            let id = object(&obj, "nav.walking")?;
            with(lua, |w| Ok(w.nav().agent(id).is_some_and(|a| a.walking())))
        })?,
    )?;
    t.set("obstacle", lua.create_function(|lua, (obj, opts): (Value, Option<Table>)| obstacle(lua, obj, opts))?)?;
    t.set(
        "unobstacle",
        lua.create_function(|lua, obj: Value| {
            let id = object(&obj, "nav.unobstacle")?;
            with(lua, |w| Ok(w.nav_mut().remove_obstacle(id)))
        })?,
    )?;
    t.set("link", lua.create_function(|lua, (from, to, opts): (Value, Value, Option<Table>)| runtime_link(lua, from, to, opts))?)?;
    t.set(
        "unlink",
        lua.create_function(|lua, id: u32| {
            let removed = with(lua, |w| Ok(w.nav_mut().remove_link(id)))?;
            if removed {
                let callbacks: Table = lua.named_registry_value(LINK_CALLBACKS)?;
                callbacks.raw_set(id, Value::Nil)?;
            }
            Ok(removed)
        })?,
    )?;
    t.set(
        "area",
        lua.create_function(|lua, (name, ONum(cost)): (String, ONum)| {
            let cost = cost.unwrap_or(1.0);
            // Both "no such area" and "bad cost" used to return false, so a script could not tell a typo in the name
            // from a price the grid would never use. The range is an error; an unknown name stays the documented false.
            if !(0.01..=1000.0).contains(&cost) {
                return Err(rt(format!("nav.area: cost must be 0.01 .. 1000, got {cost}")));
            }
            with(lua, |w| Ok(w.nav_mut().price(&name, cost)))
        })?,
    )?;
    t.set(
        "mark",
        lua.create_function(|lua, (name, min, max): (String, Value, Value)| {
            with(lua, |w| {
                let a = to_point(w, &min, "nav.mark: min")?;
                let b = to_point(w, &max, "nav.mark: max")?;
                Ok(w.nav_mut().mark(&name, a, b))
            })
        })?,
    )?;
    g.set("nav", t)
}
