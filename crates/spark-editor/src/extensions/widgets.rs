//! `ui`: the widgets an extension puts into its panel or inspector section. It is drawn anew every frame, so a widget
//! takes the present value and returns the new one: `count, changed = ui:slider("Count", count, 1, 100)`.
//!
//! `ui` has no state: it always means the innermost container, so the functions given to `row` or `group` can use the
//! same `ui`.

use std::rc::Rc;

use eframe::egui::{self, Align2, Color32, FontId, RichText, Stroke, pos2, vec2};
use engine::script::tool;
use mlua::{Function, Lua, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};

use super::marks::ink;
use super::{host, icon_of, rt, scene};
use crate::i18n::t;
use crate::scene::inspector::{color_from_u8, color_to_u8};
use crate::theme::{self, icon};

type Res<T> = mlua::Result<T>;
type Options = Option<Table>;

struct Panel;

pub(super) fn argument(lua: &Lua) -> Res<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(Panel)?)]))
}

/// The innermost `egui::Ui` of the running call.
fn with<R>(lua: &Lua, f: impl FnOnce(&mut egui::Ui) -> Res<R>) -> Res<R> {
    let ui = host(lua)?.ui.borrow().last().cloned().ok_or_else(|| rt("ui works only while its panel is drawn"))?;
    ui.borrow_mut_scoped::<egui::Ui, _>(f)?
}

/// Runs `f` with `child` as the innermost container.
fn inside(lua: &Lua, child: &mut egui::Ui, f: &Function) -> Res<()> {
    let host = host(lua)?;
    lua.scope(|scope| {
        host.ui.borrow_mut().push(scope.create_any_userdata_ref_mut(child)?);
        let result = f.call::<()>(());
        host.ui.borrow_mut().pop();
        result
    })
}

fn get<T: mlua::FromLua>(options: &Options, key: &str) -> Res<Option<T>> {
    options.as_ref().map_or(Ok(None), |t| t.get(key))
}

fn check(options: &Options, what: &str, known: &[&str]) -> Res<()> {
    options.as_ref().map_or(Ok(()), |t| tool::options(t, what, known))
}

fn tint(options: &Options, what: &str) -> Res<Option<Color32>> {
    match get::<Value>(options, "color")? {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => tool::color(&v, &format!("{what}: color")).map(|c| Some(ink(c))),
    }
}

/// A caption on the left and the field on the right, as in the inspector.
fn row<R>(ui: &mut egui::Ui, label: &str, field: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut out = None;
    theme::form_row(ui, label, |ui| out = Some(field(ui)));
    out.expect("the field of a row is always drawn")
}

fn drag<'a>(v: &'a mut f64, o: &Options) -> Res<egui::DragValue<'a>> {
    let (min, max) = (get::<f64>(o, "min")?.unwrap_or(f64::NEG_INFINITY), get::<f64>(o, "max")?.unwrap_or(f64::INFINITY));
    let step = get::<f64>(o, "step")?;
    let whole = step.is_some_and(|s| s.fract() == 0.);
    let mut field =
        egui::DragValue::new(v).range(min..=max.max(min)).speed(step.map_or(0.05, |s| s * 0.2)).max_decimals(if whole { 0 } else { 4 });
    if let Some(suffix) = get::<String>(o, "suffix")? {
        field = field.suffix(format!(" {suffix}"));
    }
    Ok(field)
}

/// Snaps to whole steps from `from`.
fn stepped(v: f64, step: Option<f64>, from: f64) -> f64 {
    match step {
        Some(step) if step > 0. => ((v - from) / step).round() * step + from,
        _ => v,
    }
}

fn picture(lua: &Lua, ui: &egui::Ui, path: &str) -> Res<Option<egui::TextureHandle>> {
    let host = host(lua)?;
    if let Some(known) = host.images.borrow().get(path) {
        return Ok(known.clone());
    }
    let full = host.inside(path)?;
    let read = || -> Option<egui::ColorImage> {
        let image = image::ImageReader::open(&full).ok()?.with_guessed_format().ok()?.decode().ok()?;
        // A thumbnail: the whole picture is not needed in the interface.
        let small = image.thumbnail(512, 512).to_rgba8();
        let size = [small.width() as usize, small.height() as usize];
        Some(egui::ColorImage::from_rgba_unmultiplied(size, small.as_raw()))
    };
    let texture = read().map(|image| ui.ctx().load_texture(format!("extension {path}"), image, egui::TextureOptions::LINEAR));
    host.images.borrow_mut().insert(path.to_owned(), texture.clone());
    Ok(texture)
}

impl UserData for Panel {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("width", |lua, _| with(lua, |ui| Ok(ui.available_width())));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("heading", |lua, _, text: String| {
            with(lua, |ui| {
                ui.label(RichText::new(text).strong().size(15.));
                Ok(())
            })
        });
        methods.add_method("label", |lua, _, (text, o): (Value, Options)| {
            check(&o, "ui:label", &["color", "size", "strong", "mono"])?;
            let mut text = RichText::new(text.to_string()?);
            if let Some(c) = tint(&o, "ui:label")? {
                text = text.color(c);
            }
            if let Some(size) = get::<f32>(&o, "size")? {
                text = text.size(size.clamp(6., 96.));
            }
            if get::<bool>(&o, "strong")? == Some(true) {
                text = text.strong();
            }
            if get::<bool>(&o, "mono")? == Some(true) {
                text = text.monospace();
            }
            with(lua, |ui| {
                ui.add(egui::Label::new(text).wrap());
                Ok(())
            })
        });
        methods.add_method("note", |lua, _, text: String| {
            with(lua, |ui| {
                ui.add(egui::Label::new(RichText::new(text).small().color(theme::TEXT_DIM)).wrap());
                Ok(())
            })
        });
        methods.add_method("separator", |lua, _, ()| {
            with(lua, |ui| {
                theme::divider(ui);
                Ok(())
            })
        });
        methods.add_method("space", |lua, _, points: Option<f32>| {
            with(lua, |ui| {
                ui.add_space(points.unwrap_or(8.).clamp(0., 1000.));
                Ok(())
            })
        });
        methods.add_method("button", |lua, _, (text, o): (String, Options)| {
            check(&o, "ui:button", &["enabled", "icon", "tip", "primary", "wide"])?;
            let text = match get::<String>(&o, "icon")? {
                Some(name) => format!("{}  {text}", icon_of(&name)?),
                None => text,
            };
            let button = if get(&o, "primary")? == Some(true) { theme::primary_button(text) } else { egui::Button::new(text) };
            let (enabled, tip) = (get(&o, "enabled")?.unwrap_or(true), get::<String>(&o, "tip")?);
            let wide = get(&o, "wide")? == Some(true);
            with(lua, |ui| {
                let mut response = if wide {
                    let size = vec2(ui.available_width(), theme::CONTROL_HEIGHT);
                    ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, button)).inner
                } else {
                    ui.add_enabled(enabled, button)
                };
                if let Some(tip) = tip {
                    response = response.on_hover_text(&tip).on_disabled_hover_text(&tip);
                }
                Ok(response.clicked())
            })
        });
        methods.add_method("checkbox", |lua, _, (label, mut v): (String, bool)| {
            with(lua, |ui| {
                let changed = theme::setting_switch(ui, &mut v, &label).changed();
                Ok((v, changed))
            })
        });
        methods.add_method("slider", |lua, _, (label, mut v, min, max, o): (String, f64, f64, f64, Options)| {
            check(&o, "ui:slider", &["step", "log", "suffix"])?;
            if !(min.is_finite() && max.is_finite() && min <= max) {
                return Err(rt("ui:slider: the range must be two numbers, the smaller first"));
            }
            let (step, log, suffix) = (get::<f64>(&o, "step")?, get(&o, "log")? == Some(true), get::<String>(&o, "suffix")?);
            with(lua, |ui| {
                let changed = row(ui, &label, |ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 64.).max(40.);
                    let whole = step.is_some_and(|s| s.fract() == 0.);
                    let mut slider = egui::Slider::new(&mut v, min..=max).logarithmic(log).max_decimals(if whole { 0 } else { 3 });
                    if let Some(suffix) = suffix {
                        slider = slider.suffix(format!(" {suffix}"));
                    }
                    ui.add(slider).changed()
                });
                Ok((stepped(v, step, min).clamp(min, max), changed))
            })
        });
        methods.add_method("number", |lua, _, (label, mut v, o): (String, f64, Options)| {
            check(&o, "ui:number", &["min", "max", "step", "suffix"])?;
            let step = get::<f64>(&o, "step")?;
            let changed = {
                let field = drag(&mut v, &o)?;
                with(lua, |ui| Ok(row(ui, &label, |ui| ui.add(field).changed())))?
            };
            Ok((if changed { stepped(v, step, 0.) } else { v }, changed))
        });
        methods.add_method("text", |lua, _, (label, mut v, o): (String, String, Options)| {
            check(&o, "ui:text", &["hint", "lines"])?;
            let (hint, lines) = (get::<String>(&o, "hint")?.unwrap_or_default(), get::<usize>(&o, "lines")?.unwrap_or(1).clamp(1, 60));
            with(lua, |ui| {
                let changed = row(ui, &label, |ui| {
                    let field =
                        if lines > 1 { egui::TextEdit::multiline(&mut v).desired_rows(lines) } else { egui::TextEdit::singleline(&mut v) };
                    ui.add(field.hint_text(hint).desired_width(f32::INFINITY)).changed()
                });
                Ok((v, changed))
            })
        });
        methods.add_method("choice", |lua, _, (label, v, list): (String, Option<String>, Vec<String>)| choice(lua, &label, v, &list));
        methods.add_method("file", |lua, _, (label, v, ending): (String, Option<String>, Option<String>)| {
            let ending = ending.unwrap_or_default().to_lowercase();
            let files: Vec<String> = host(lua)?.files().iter().filter(|f| f.to_lowercase().ends_with(&ending)).cloned().collect();
            choice(lua, &label, v, &files)
        });
        methods.add_method("color", |lua, _, (label, v): (String, Value)| {
            let c = tool::color(&v, "ui:color")?;
            let mut bytes = color_to_u8([c.r, c.g, c.b, c.a]);
            let changed = with(lua, |ui| Ok(row(ui, &label, |ui| ui.color_edit_button_srgba_unmultiplied(&mut bytes).changed())))?;
            // Without a change the value comes back as it was, not rounded to bytes.
            let [r, g, b, a] = if changed { color_from_u8(bytes) } else { [c.r, c.g, c.b, c.a] };
            Ok((tool::color_value(lua, engine::Color::rgba(r, g, b, a))?, changed))
        });
        methods.add_method("vector", |lua, _, (label, v, o): (String, Value, Options)| {
            check(&o, "ui:vector", &["min", "max", "step", "suffix"])?;
            let v = tool::vec3(&v, "ui:vector")?;
            let mut parts = v.to_array().map(f64::from);
            let mut changed = false;
            {
                let [x, y, z] = &mut parts;
                let fields = [drag(x, &o)?, drag(y, &o)?, drag(z, &o)?];
                with(lua, |ui| {
                    row(ui, &label, |ui| {
                        ui.horizontal(|ui| {
                            let width = ((ui.available_width() - 8.) / 3.).max(36.);
                            ui.spacing_mut().item_spacing.x = 4.;
                            for field in fields {
                                changed |= ui.add_sized([width, theme::CONTROL_HEIGHT], field).changed();
                            }
                        });
                    });
                    Ok(())
                })?;
            }
            let v = if changed { engine::Vec3::from_array(parts.map(|p| p as f32)) } else { v };
            Ok((tool::vector(v), changed))
        });
        // The chosen node: the button takes the selected one.
        methods.add_method("node", |lua, _, (label, v): (String, Value)| {
            let now = scene::node_id(&v, "ui:node")?;
            let shown = match &now {
                Some(_) => v.to_string().unwrap_or_default(),
                None => t("extensions.no_node").to_owned(),
            };
            let (pick, clear) = with(lua, |ui| {
                Ok(row(ui, &label, |ui| {
                    ui.horizontal(|ui| {
                        let clear =
                            now.is_some() && theme::icon_button_sized(ui, icon::CLOSE, false, t("extensions.clear_node"), 22.).clicked();
                        let pick = theme::icon_button_sized(ui, icon::PICK, false, t("extensions.pick_node"), 22.).clicked();
                        ui.add(egui::Label::new(shown).truncate());
                        (pick, clear)
                    })
                    .inner
                }))
            })?;
            if clear {
                return Ok((Value::Nil, true));
            }
            if pick && let Some(id) = scene::primary(lua)? {
                let changed = now.as_ref() != Some(&id);
                return Ok((scene::node(lua, id)?, changed));
            }
            Ok((v, false))
        });
        methods.add_method("progress", |lua, _, (part, text): (f32, Option<String>)| {
            with(lua, |ui| {
                let mut bar = egui::ProgressBar::new(part.clamp(0., 1.));
                if let Some(text) = text {
                    bar = bar.text(text);
                }
                ui.add(bar);
                Ok(())
            })
        });
        methods.add_method("image", |lua, _, (path, height): (String, Option<f32>)| {
            with(lua, |ui| {
                let height = height.unwrap_or(64.).clamp(8., 2000.);
                let response = match picture(lua, ui, &path)? {
                    Some(texture) => {
                        let size = texture.size_vec2();
                        let scale = (height / size.y).min(ui.available_width() / size.x);
                        ui.add(egui::Image::new((texture.id(), size * scale)).sense(egui::Sense::click()))
                    }
                    None => ui.add_sized([height, height], egui::Label::new(RichText::new(icon::IMAGE).size(20.).color(theme::TEXT_FAINT))),
                };
                Ok(response.on_hover_text(&path).clicked())
            })
        });
        methods.add_method("row", |lua, _, f: Function| with(lua, |ui| ui.horizontal_wrapped(|ui| inside(lua, ui, &f)).inner));
        methods.add_method("group", |lua, _, (title, f, o): (String, Function, Options)| {
            check(&o, "ui:group", &["open"])?;
            let open = get(&o, "open")?.unwrap_or(true);
            with(lua, |ui| {
                let shown = egui::CollapsingHeader::new(&title).default_open(open).show(ui, |ui| inside(lua, ui, &f));
                shown.body_returned.unwrap_or(Ok(()))
            })
        });
        methods.add_method("scroll", |lua, _, (height, f): (f32, Function)| {
            with(lua, |ui| {
                let id = ui.next_auto_id();
                ui.skip_ahead_auto_ids(1);
                let area = egui::ScrollArea::vertical().id_salt(id).max_height(height.clamp(16., 10_000.)).auto_shrink([false, true]);
                area.show(ui, |ui| inside(lua, ui, &f)).inner
            })
        });
        methods.add_method("grid", |lua, _, (columns, f): (usize, Function)| {
            if !(1..=64).contains(&columns) {
                return Err(rt("ui:grid: 1 to 64 columns"));
            }
            with(lua, |ui| {
                let id = ui.next_auto_id();
                ui.skip_ahead_auto_ids(1);
                egui::Grid::new(id).num_columns(columns).striped(true).show(ui, |ui| inside(lua, ui, &f)).inner
            })
        });
        methods.add_method("end_row", |lua, _, ()| {
            with(lua, |ui| {
                ui.end_row();
                Ok(())
            })
        });
        methods.add_method("canvas", |lua, _, (height, f): (f32, Function)| {
            with(lua, |ui| {
                let size = vec2(ui.available_width().max(1.), height.clamp(1., 10_000.));
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                let mouse = response.hover_pos().or(response.interact_pointer_pos()).map(|p| p - rect.min);
                let shapes: Shapes = Rc::default();
                let canvas = Canvas {
                    size,
                    mouse,
                    held: response.is_pointer_button_down_on(),
                    clicked: response.clicked(),
                    painter: ui.painter_at(rect),
                    origin: rect.min,
                    shapes: shapes.clone(),
                };
                ui.painter().rect_filled(rect, theme::RADIUS, theme::INPUT_BG);
                let result = f.call::<()>(lua.create_userdata(canvas)?);
                ui.painter_at(rect).extend(shapes.take());
                result
            })
        });
    }
}

fn choice(lua: &Lua, label: &str, v: Option<String>, list: &[String]) -> Res<(Option<String>, bool)> {
    with(lua, |ui| {
        let mut now = v.clone();
        row(ui, label, |ui| {
            let width = ui.available_width();
            let shown = now.clone().unwrap_or_else(|| "…".to_owned());
            egui::ComboBox::from_id_salt(("extension", label)).width(width).truncate().selected_text(shown).show_ui(ui, |ui| {
                // Only the rows in sight are drawn: a project can have thousands of files.
                let height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().max_height(320.).show_rows(ui, height, list.len(), |ui, rows| {
                    for item in &list[rows] {
                        if ui.selectable_label(now.as_ref() == Some(item), item).clicked() {
                            now = Some(item.clone());
                            ui.close();
                        }
                    }
                });
            });
        });
        let changed = now != v;
        Ok((now, changed))
    })
}

type Shapes = Rc<std::cell::RefCell<Vec<egui::Shape>>>;

/// A rectangle to draw on; coordinates are points from its top left corner.
struct Canvas {
    size: egui::Vec2,
    mouse: Option<egui::Vec2>,
    held: bool,
    clicked: bool,
    painter: egui::Painter,
    origin: egui::Pos2,
    shapes: Shapes,
}

impl Canvas {
    fn at(&self, x: f32, y: f32) -> egui::Pos2 {
        pos2(self.origin.x + x, self.origin.y + y)
    }

    fn add(&self, shape: egui::Shape) -> Res<()> {
        let mut shapes = self.shapes.borrow_mut();
        if shapes.len() >= 100_000 {
            return Err(rt("a canvas draws more than 100000 shapes"));
        }
        shapes.push(shape);
        Ok(())
    }
}

fn paint(v: &Value, what: &str) -> Res<Color32> {
    if v.is_nil() { Ok(theme::ACCENT) } else { tool::color(v, what).map(ink) }
}

impl UserData for Canvas {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("width", |_, c| Ok(c.size.x));
        fields.add_field_method_get("height", |_, c| Ok(c.size.y));
        fields.add_field_method_get("mouse", |_, c| Ok(c.mouse.map_or(Value::Nil, |m| tool::vector(engine::Vec3::new(m.x, m.y, 0.)))));
        fields.add_field_method_get("held", |_, c| Ok(c.held));
        fields.add_field_method_get("clicked", |_, c| Ok(c.clicked));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("line", |_, c, (x1, y1, x2, y2, color, width): (f32, f32, f32, f32, Value, Option<f32>)| {
            let stroke = Stroke::new(width.unwrap_or(1.5), paint(&color, "canvas:line")?);
            c.add(egui::Shape::line_segment([c.at(x1, y1), c.at(x2, y2)], stroke))
        });
        methods.add_method("rect", |_, c, (x, y, w, h, color, o): (f32, f32, f32, f32, Value, Options)| {
            check(&o, "canvas:rect", &["radius", "outline"])?;
            let color = paint(&color, "canvas:rect")?;
            let rect = egui::Rect::from_min_size(c.at(x, y), vec2(w, h));
            let radius = get::<f32>(&o, "radius")?.unwrap_or(0.);
            c.add(match get::<f32>(&o, "outline")? {
                Some(width) => egui::Shape::rect_stroke(rect, radius, Stroke::new(width, color), egui::StrokeKind::Inside),
                None => egui::Shape::rect_filled(rect, radius, color),
            })
        });
        methods.add_method("circle", |_, c, (x, y, radius, color, o): (f32, f32, f32, Value, Options)| {
            check(&o, "canvas:circle", &["outline"])?;
            let color = paint(&color, "canvas:circle")?;
            c.add(match get::<f32>(&o, "outline")? {
                Some(width) => egui::Shape::circle_stroke(c.at(x, y), radius, Stroke::new(width, color)),
                None => egui::Shape::circle_filled(c.at(x, y), radius, color),
            })
        });
        methods.add_method("text", |_, c, (x, y, text, o): (f32, f32, String, Options)| {
            check(&o, "canvas:text", &["color", "size", "center"])?;
            let color = tint(&o, "canvas:text")?.unwrap_or(theme::TEXT);
            let size = get::<f32>(&o, "size")?.unwrap_or(12.).clamp(4., 200.);
            let align = if get(&o, "center")? == Some(true) { Align2::CENTER_CENTER } else { Align2::LEFT_TOP };
            let galley = c.painter.layout_no_wrap(text, FontId::proportional(size), color);
            let at = align.anchor_size(c.at(x, y), galley.size()).min;
            c.add(egui::Shape::galley(at, galley, color))
        });
    }
}
