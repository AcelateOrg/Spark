//! `cameras.add({...})`: cameras besides the main one (see `spark_core::view`).

use mlua::{Lua, UserDataMethods, Value};
use spark_core::view::{CameraView, FULL_SCREEN, ScreenRect, ViewTarget, local};
use spark_core::zones::Zones;
use spark_core::{Vec2, World};

use crate::convert::*;
use crate::types::{LuaColor, LuaTexture, Obj, to_parent};
use crate::zones::{Handle, Zone, number, to_rotation, vector};

/// A part of the screen: `{ x, y, width, height }` as shares of it, `nil` = all of it.
pub(crate) fn to_rect(v: &Value, what: &str) -> LuaResult<Option<ScreenRect>> {
    let bad = || rt(format!("{what}: expected {{ x, y, width, height }} as shares of the screen, like {{ 0, 0, 0.5, 1 }}"));
    let t = match v {
        Value::Nil => return Ok(None),
        Value::Table(t) => t,
        _ => return Err(bad()),
    };
    let mut out = [0.0; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        let v: Value = t.get(i + 1)?;
        *slot = in_range(to_num(&v, what).map_err(|_| bad())?, 0.0, 1.0, what, "")?;
    }
    if out[2] <= 0.0 || out[3] <= 0.0 {
        return Err(rt(format!("{what}: width and height must be greater than 0")));
    }
    Ok(Some(out))
}

pub(crate) fn rect_value(lua: &Lua, rect: Option<ScreenRect>) -> LuaResult<Value> {
    rect.map_or(Ok(Value::Nil), |r| Ok(Value::Table(lua.create_sequence_from(r)?)))
}

/// Size of the picture and, for a part of the screen, the part.
fn picture(w: &World, view: &CameraView) -> (Option<ScreenRect>, (u32, u32)) {
    match view.target {
        ViewTarget::Screen(rect) => (Some(rect), w.canvas.output_size()),
        ViewTarget::Texture(t) => (None, w.assets.texture(t).map_or((1, 1), |t| (t.width, t.height))),
    }
}

impl Zone for CameraView {
    const TABLE: &'static str = "cameras";

    fn keys() -> String {
        "position, rotation, fov, near, far, ortho, layers, object, target, rect, enabled, every, effects, background, mirrors, order"
            .into()
    }

    fn list(world: &mut World) -> &mut Zones<Self> {
        &mut world.views
    }

    fn check(&self) -> LuaResult<()> {
        if self.camera.near >= self.camera.far {
            return Err(rt(format!("cameras: near ({}) must be smaller than far ({})", self.camera.near, self.camera.far)));
        }
        Ok(())
    }

    fn set(&mut self, lua: &Lua, key: &str, v: &Value, what: &str) -> LuaResult<bool> {
        match key {
            "position" => self.camera.position = to_vec3(v, what)?,
            "rotation" => self.camera.rotation = to_rotation(v, what)?,
            "fov" => self.camera.fov = in_range(to_num(v, what)?, 1.0, 179.0, what, " degrees (vertical field of view)")?,
            "near" => self.camera.near = positive(to_num(v, what)?, what)?,
            "far" => self.camera.far = positive(to_num(v, what)?, what)?,
            "ortho" => {
                self.camera.ortho = match v {
                    Value::Nil | Value::Boolean(false) => None,
                    v => Some(to_num(v, what)?.max(0.001)),
                }
            }
            "layers" => self.camera.layers = to_layers(v, what)?,
            "object" => self.object = to_parent(v, what)?,
            "target" => {
                self.target = match v {
                    Value::Nil => ViewTarget::Screen(FULL_SCREEN),
                    Value::UserData(ud) if ud.is::<crate::windows::LuaGameWindow>() => {
                        let id = ud.borrow::<crate::windows::LuaGameWindow>()?.0;
                        let texture = with(lua, |w| Ok(w.windows.get(id).map(|w| w.texture)))?;
                        ViewTarget::Texture(texture.ok_or_else(|| rt(format!("{what}: this window is closed")))?)
                    }
                    Value::UserData(ud) => {
                        let id = ud.borrow::<LuaTexture>().map_err(|_| rt(format!("{what}: expected Texture.target(width, height)")))?.0;
                        if !with(lua, |w| Ok(w.assets.is_render_target(id)))? {
                            return Err(rt(format!("{what}: a camera can only draw into a texture made by Texture.target(width, height)")));
                        }
                        ViewTarget::Texture(id)
                    }
                    _ => return Err(rt(format!("{what}: expected Texture.target(width, height), got {}", v.type_name()))),
                }
            }
            "rect" => self.target = ViewTarget::Screen(to_rect(v, what)?.unwrap_or(FULL_SCREEN)),
            "enabled" => self.enabled = to_bool(v, what)?,
            "every" => self.every = in_range(to_num(v, what)?, 1.0, 1000.0, what, " frames")? as u32,
            "effects" => self.effects = to_bool(v, what)?,
            "mirrors" => self.mirrors = to_bool(v, what)?,
            "background" => self.background = if v.is_nil() { None } else { Some(to_color(v, what)?) },
            "order" => self.order = to_num(v, what)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn get(&self, lua: &Lua, key: &str) -> LuaResult<Option<Value>> {
        Ok(Some(match key {
            "position" => return vector(self.camera.position),
            "rotation" => return vector(euler(self.camera.rotation)),
            "fov" => return number(self.camera.fov),
            "near" => return number(self.camera.near),
            "far" => return number(self.camera.far),
            "ortho" => return self.camera.ortho.map_or(Ok(Some(Value::Nil)), number),
            "layers" => layers_table(lua, self.camera.layers)?,
            "object" => self.object.map_or(Ok(Value::Nil), |id| lua.create_userdata(Obj(id)).map(Value::UserData))?,
            "target" => match self.target {
                ViewTarget::Texture(t) => Value::UserData(lua.create_userdata(LuaTexture(t))?),
                ViewTarget::Screen(_) => Value::Nil,
            },
            "rect" => match self.target {
                ViewTarget::Screen(r) => rect_value(lua, Some(r))?,
                ViewTarget::Texture(_) => Value::Nil,
            },
            "enabled" => Value::Boolean(self.enabled),
            "every" => return number(self.every as f32),
            "effects" => Value::Boolean(self.effects),
            "mirrors" => Value::Boolean(self.mirrors),
            "background" => match self.background {
                Some(c) => Value::UserData(lua.create_userdata(LuaColor(c))?),
                None => Value::Nil,
            },
            "order" => return number(self.order),
            _ => return Ok(None),
        }))
    }

    fn methods<M: UserDataMethods<Handle<Self>>>(m: &mut M) {
        // Turns a camera that stands on its own; one that follows an object looks where the object does.
        m.add_method("look_at", |lua, this, target: Value| {
            with(lua, |w| {
                let point = to_point(w, &target, "camera:look_at")?;
                let Some(mut view) = w.views.get(this.id).cloned() else { return Ok(()) };
                let Some(mut camera) = view.world_camera(&w.scene, 1.0) else { return Ok(()) };
                camera.look_at(point);
                let base = view.object.map_or(spark_core::Quat::IDENTITY, |id| w.scene.rigid_rotation(id));
                view.camera.rotation = (base.inverse() * camera.rotation).normalize();
                if let Some(slot) = w.views.get_mut(this.id) {
                    *slot = view;
                }
                Ok(())
            })
        });
        // World point -> pixel of the screen (or of the texture) and depth, nothing when it is behind the camera.
        m.add_method("world_to_screen", |lua, this, p: Value| {
            with(lua, |w| {
                let p = to_point(w, &p, "camera:world_to_screen")?;
                let none = mlua::Variadic::<f32>::new();
                let Some(view) = w.views.get(this.id).cloned() else { return Ok(none) };
                let Some(camera) = view.world_camera(&w.scene, 1.0) else { return Ok(none) };
                let (rect, full) = picture(w, &view);
                let (shift, size) = local(rect, Vec2::ZERO, full);
                Ok(camera.world_to_screen(p, size).map_or(none, |(px, d)| [px.x - shift.x, px.y - shift.y, d].into_iter().collect()))
            })
        });
        // Pixel of the screen (default: the mouse) or of the texture -> origin and direction of a ray in the world.
        m.add_method("screen_to_ray", |lua, this, (ONum(x), ONum(y)): (ONum, ONum)| {
            with(lua, |w| {
                let Some(view) = w.views.get(this.id).cloned() else { return Ok(None) };
                let Some(camera) = view.world_camera(&w.scene, 1.0) else { return Ok(None) };
                let mouse = w.input.mouse_position;
                let (rect, full) = picture(w, &view);
                let (px, size) = local(rect, Vec2::new(x.unwrap_or(mouse.x), y.unwrap_or(mouse.y)), full);
                let (from, along) = camera.screen_to_ray(px, size);
                Ok(Some((vv(from), vv(along))))
            })
            .map(|ray| ray.map_or((None, None), |(a, b)| (Some(a), Some(b))))
        });
    }
}
