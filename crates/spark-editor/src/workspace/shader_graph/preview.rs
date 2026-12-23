//! The object in the corner of a material graph that wears the material.

use eframe::egui;
use engine::shader_graph::{Graph, Input, KINDS, Node, Width};
use engine::{Color, ImageData, Material, MeshSource, ObjectId, Quat, ShaderData, ShaderId, Sun, Vec3, World};

use crate::preview::gpu::Surface;

/// What fits into the parameters of a shader: every one takes at most 16 bytes.
const ROOM: usize = engine::shader::MAX_PARAMS_SIZE / 16;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Shape {
    #[default]
    Sphere,
    Cube,
    Plane,
}

/// The shader of a graph for the preview. Values that are being changed go in as parameters, so a drag does not compile
/// the shader for every step.
pub(super) struct Code {
    pub(super) wgsl: String,
    values: Vec<(String, Vec<f32>)>,
}

impl Code {
    /// `hot` are the sockets that change right now.
    pub(super) fn of(graph: &Graph, show: Option<&str>, hot: &[(String, String)]) -> Result<Self, engine::shader_graph::Problem> {
        let mut graph = graph.clone();
        let mut values = Vec::new();
        for param in &mut graph.params {
            let now = param.value.clone();
            param.value.fill(0.0);
            values.push((param.name.clone(), now));
        }
        for (id, socket) in hot {
            if graph.params.len() >= ROOM {
                break;
            }
            let Some(node) = graph.nodes.iter_mut().find(|n| n.id == *id) else { continue };
            let Some(Input::Value(value)) = node.inputs.get(socket).cloned() else { continue };
            let name = format!("spark_hot_{}", values.len());
            node.inputs.insert(socket.clone(), Input::Wire { node: name.clone(), output: "value".into() });
            let settings = [("param".to_string(), name.clone())].into();
            graph.nodes.push(Node { id: name.clone(), kind: "param".into(), settings, ..Default::default() });
            graph.params.push(engine::shader_graph::GraphParam { name: name.clone(), value: vec![0.0; value.len()], color: false });
            values.push((name, value));
        }
        Ok(Self { wgsl: graph.to_wgsl(show)?, values })
    }
}

/// The node a compiler message is about: every line of a graph's shader ends with the node it comes from.
pub(super) fn blame(graph: &Graph, wgsl: &str, message: &str) -> Option<String> {
    let place = message.lines().find_map(|l| l.trim_start().strip_prefix("-->").or_else(|| l.trim_start().strip_prefix("┌─")))?;
    let mut numbers = place.rsplit(':');
    numbers.next();
    let line: usize = numbers.next()?.trim().parse().ok()?;
    let lines: Vec<&str> = wgsl.lines().take(line).collect();
    let named =
        lines.iter().rev().take(64).find_map(|l| l.rsplit_once("// ").map(|(_, id)| id.trim()).filter(|id| graph.node(id).is_some()));
    named.map(str::to_owned)
}

pub(super) struct Preview {
    surface: Surface,
    world: World,
    object: ObjectId,
    shader: Option<ShaderId>,
    wgsl: String,
    pub(super) shape: Shape,
    made: Option<Shape>,
    turn: egui::Vec2,
    zoom: f32,
}

impl Preview {
    pub(super) fn new() -> Result<Self, String> {
        let mut world = World::new();
        world.assets.isolate_renderer_cache();
        let sky = world.assets.add_cubemap(crate::preview::material::studio_sky())?;
        world.scene.sky = Some(engine::Sky::cubemap(sky).with_lighting(0.92));
        world.scene.background = Color::hex(0x26272b);
        world.scene.sun = Sun { direction: Vec3::new(0.68, -1.0, -0.86).normalize(), intensity: 1.2, ..Default::default() };
        let checks = ImageData::checker(256, 8, Color::hex(0xd9d9d9), Color::hex(0x8a9099));
        let texture = world.assets.add_texture(checks);
        let mesh = world.assets.add_mesh_from(&MeshSource::Sphere { radius: 0.5, segments: 64 })?;
        let object = world.spawn(mesh, Material { texture: Some(texture), ..Material::pbr(Color::WHITE, 0.0, 0.5) });
        Ok(Self {
            surface: Surface::default(),
            world,
            object,
            shader: None,
            wgsl: String::new(),
            shape: Shape::default(),
            made: Some(Shape::Sphere),
            turn: egui::vec2(-0.5, -0.3),
            zoom: 1.0,
        })
    }

    /// Shows the shader; an error leaves the last one that worked.
    pub(super) fn set(&mut self, code: &Code) -> Result<(), String> {
        let assets = &mut self.world.assets;
        if code.wgsl != self.wgsl {
            match self.shader.and_then(|id| assets.shader_mut(id)) {
                Some(shader) => shader.recompile(&code.wgsl)?,
                None => {
                    ShaderData::compile("graph", &code.wgsl)?;
                    self.shader = Some(assets.add_shader("graph", &code.wgsl)?);
                }
            }
            self.wgsl.clone_from(&code.wgsl);
        }
        if let Some(shader) = self.shader.and_then(|id| assets.shader_mut(id)) {
            for (name, value) in &code.values {
                shader.set_param(name, value)?;
            }
        }
        self.world.scene[self.object].material.shader = self.shader;
        Ok(())
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<String> {
        let response = ui.interact(rect, ui.id().with("graph-preview"), egui::Sense::drag());
        self.turn += response.drag_delta() * 0.01;
        self.turn.y = self.turn.y.clamp(-1.5, 1.5);
        if response.contains_pointer() {
            let wheel = ui.input(|i| i.smooth_scroll_delta().y);
            self.zoom = (self.zoom * (-wheel * 0.003).exp()).clamp(0.5, 3.0);
        }
        if self.made != Some(self.shape) {
            let source = match self.shape {
                Shape::Sphere => MeshSource::Sphere { radius: 0.5, segments: 64 },
                Shape::Cube => MeshSource::Cube { size: 0.72 },
                Shape::Plane => MeshSource::Quad { width: 1.0, height: 1.0, tile: None, cell: None, surface: false },
            };
            match self.world.assets.add_mesh_from(&source) {
                Ok(mesh) => self.world.set_mesh(self.object, mesh),
                Err(e) => return Some(e),
            }
            self.made = Some(self.shape);
        }
        let object = &mut self.world.scene[self.object];
        object.transform.rotation = Quat::from_rotation_y(self.turn.x);
        let camera = &mut self.world.scene.camera;
        camera.rotation = Quat::from_rotation_x(self.turn.y);
        camera.position = camera.rotation * Vec3::new(0.0, 0.0, 1.9 * self.zoom);
        camera.fov = 38.0;
        camera.near = 0.01;
        camera.far = 20.0;
        self.world.time.elapsed = ui.input(|i| i.time);
        self.surface.set_gpu(crate::preview::gpu::shared(ui.ctx()).as_ref());
        let error = self.surface.draw(ui, rect, &mut self.world);
        if self.wgsl.contains("frame.time") {
            ui.ctx().request_repaint();
        }
        error
    }
}

/// How many numbers come out of the `any` sockets of every node.
pub(super) fn widths(graph: &Graph) -> std::collections::HashMap<String, usize> {
    fn walk(graph: &Graph, id: &str, done: &mut std::collections::HashMap<String, usize>) -> usize {
        if let Some(width) = done.get(id) {
            return *width;
        }
        // A circle ends here.
        done.insert(id.to_owned(), 1);
        let Some((node, kind)) = graph.node(id).and_then(|n| Some((n, n.kind()?))) else { return 1 };
        let width = match kind.name {
            "param" => graph.params.iter().find(|p| p.name == node.setting("param")).map_or(1, |p| p.value.len()),
            "code" => node.setting("width").parse().unwrap_or(1),
            _ => {
                let free = kind.inputs.iter().filter(|s| s.width == Width::Any);
                let wide = free.map(|socket| match node.inputs.get(socket.name) {
                    Some(Input::Value(v)) => v.len(),
                    Some(Input::Wire { node: from, output }) => {
                        let any = walk(graph, from, done);
                        output_width(graph, from, output, any)
                    }
                    None => 1,
                });
                wide.max().unwrap_or(1)
            }
        };
        done.insert(id.to_owned(), width);
        width
    }
    let mut done = std::collections::HashMap::new();
    for node in &graph.nodes {
        walk(graph, &node.id, &mut done);
    }
    done
}

/// How many numbers an output gives; `any` is what the node makes of its free sockets.
pub(super) fn output_width(graph: &Graph, id: &str, output: &str, any: usize) -> usize {
    let kind = graph.node(id).and_then(Node::kind);
    match kind.and_then(|k| k.outputs.iter().find(|o| o.name == output)).map(|o| o.width) {
        Some(Width::Of(n)) => n,
        _ => any,
    }
}

/// The groups of kinds in the order menus show them.
pub(super) fn groups() -> Vec<&'static str> {
    let mut out: Vec<&str> = Vec::new();
    for kind in KINDS {
        if !out.contains(&kind.group) {
            out.push(kind.group);
        }
    }
    out
}
