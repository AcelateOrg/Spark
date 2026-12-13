//! Small, read-only previews for visible Project items. No game, scripts, GPU device or
//! import side effects. One worker serves a workspace; hidden files aren't preloaded.
mod geometry;
#[cfg(test)]
mod tests;

use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, TextureOptions, vec2};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

use super::{Node, t, tf, theme};
use crate::preview::asset::{self, Kind};

// At most ~12 MiB of RGBA textures, independent of the number of files in the tree.
const WIDTH: usize = 180;
const HEIGHT: usize = 120;
const CACHE: usize = 128;
const IN_FLIGHT: usize = 6;
const MIB: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Thumbnails {
    worker: Option<Worker>,
    pending: HashSet<PathBuf>,
    entries: HashMap<PathBuf, Entry>,
    version: u64,
    frame: u64,
    stopped: bool,
}

struct Worker {
    jobs: SyncSender<Job>,
    ready: Receiver<(Job, Option<Picture>)>,
}

struct Job {
    version: u64,
    path: PathBuf,
}

struct Entry {
    seen: u64,
    // A failed decode is also a result: do not retry an invalid file every frame.
    preview: Option<Preview>,
}

enum Details {
    Image(u32, u32),
    Geometry { meshes: usize, colors: Vec<Color32>, partial: bool },
}

struct Picture {
    image: ColorImage,
    details: Details,
}

pub(super) struct Preview {
    texture: TextureHandle,
    details: Details,
}

impl Preview {
    pub(super) fn paint(&self, painter: &egui::Painter, rect: Rect) {
        let size = self.texture.size_vec2();
        let scale = (rect.width() / size.x).min(rect.height() / size.y);
        let target = Rect::from_center_size(rect.center(), size * scale);
        painter.rect_filled(rect, theme::RADIUS, theme::INPUT_BG);
        painter.image(self.texture.id(), target, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)), Color32::WHITE);
    }

    pub(super) fn tooltip(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(WIDTH as f32, HEIGHT as f32), egui::Sense::hover());
        self.paint(ui.painter(), rect);
        match &self.details {
            Details::Image(w, h) => {
                ui.small(format!("{w} × {h} px"));
            }
            Details::Geometry { meshes, colors, partial } => {
                ui.small(tf("asset_cards.geometry", &[("n", meshes)]));
                if !colors.is_empty() {
                    ui.horizontal(|ui| {
                        ui.small(t("asset_cards.colors"));
                        for &color in colors {
                            let (swatch, _) = ui.allocate_exact_size(vec2(13., 13.), egui::Sense::hover());
                            ui.painter().rect_filled(swatch, 2., color);
                        }
                    });
                }
                if *partial {
                    ui.weak(t("asset_cards.partial"));
                }
            }
        }
    }
}

impl Worker {
    fn start(root: PathBuf, ctx: egui::Context) -> Option<Self> {
        let (jobs, requests) = mpsc::sync_channel::<Job>(IN_FLIGHT);
        let (send, ready) = mpsc::channel();
        std::thread::Builder::new()
            .name("spark-project-thumbnails".into())
            .stack_size(4 * MIB)
            .spawn(move || {
                for job in requests {
                    let picture = engine::panics::caught(|| decode(&root, &job.path)).ok().flatten();
                    if send.send((job, picture)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { jobs, ready })
    }
}

impl Thumbnails {
    pub(super) fn begin(&mut self, ctx: &egui::Context, version: u64) {
        self.frame = self.frame.wrapping_add(1);
        // Any referenced prefab may also have changed, not just the file on the card.
        if self.version != version {
            self.version = version;
            self.entries.clear();
            self.stopped = false;
        }
        let Some(worker) = &self.worker else { return };
        loop {
            let (job, picture) = match worker.ready.try_recv() {
                Ok(pair) => pair,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.pending.clear();
                    self.worker = None;
                    self.stopped = true;
                    break;
                }
            };
            self.pending.remove(&job.path);
            if job.version != version {
                continue;
            }
            let preview = picture.map(|p| Preview {
                texture: ctx.load_texture(job.path.to_string_lossy(), p.image, TextureOptions::LINEAR),
                details: p.details,
            });
            self.entries.insert(job.path, Entry { seen: self.frame, preview });
        }
    }

    // Only called from visible virtual rows, or the one hovered list row.
    pub(super) fn request(&mut self, ctx: &egui::Context, root: &Path, node: &Node) {
        if node.dir || self.stopped {
            return;
        }
        let path = &node.path;
        if let Some(entry) = self.entries.get_mut(path) {
            entry.seen = self.frame;
            return;
        }
        if self.pending.len() >= IN_FLIGHT || self.pending.contains(path) || !supported(path) {
            return;
        }
        if self.entries.len() + self.pending.len() >= CACHE {
            let Some((old, _)) = self.entries.iter().min_by_key(|(_, entry)| entry.seen).filter(|(_, entry)| entry.seen != self.frame)
            else {
                return;
            };
            let old = old.clone();
            self.entries.remove(&old);
        }
        if self.worker.is_none() {
            self.worker = Worker::start(root.to_owned(), ctx.clone());
        }
        let Some(worker) = &self.worker else {
            self.stopped = true;
            return;
        };
        if worker.jobs.try_send(Job { version: self.version, path: path.clone() }).is_ok() {
            self.pending.insert(path.clone());
        }
    }

    pub(super) fn get(&self, path: &Path) -> Option<&Preview> {
        self.entries.get(path)?.preview.as_ref()
    }

    pub(super) fn tooltip(&self, ui: &mut egui::Ui, path: &Path) {
        if let Some(preview) = self.get(path) {
            preview.tooltip(ui);
        } else if self.entries.contains_key(path) {
            ui.small(t("asset_cards.unavailable"));
        } else if self.pending.contains(path) {
            ui.small(t("asset.loading"));
        }
    }
}

fn supported(path: &Path) -> bool {
    crate::scene::document::is_scene_file(path) || matches!(asset::kind(path), Some(Kind::Image | Kind::Model))
}

/// Browsing must not follow project links or read an unbounded file, even if an entry
/// has been replaced since the index was built. Also used for prefab dependencies.
fn read_local(root: &Path, path: &Path, limit: usize) -> Option<Vec<u8>> {
    let relative = path.strip_prefix(root).ok()?;
    let mut cursor = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else { return None };
        cursor.push(name);
        if cursor.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    if !path.canonicalize().ok()?.starts_with(root.canonicalize().ok()?) || !path.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn decode(root: &Path, path: &Path) -> Option<Picture> {
    if crate::scene::document::is_scene_file(path) {
        return geometry::scene(root, path);
    }
    match asset::kind(path)? {
        Kind::Image => {
            let bytes = read_local(root, path, 24 * MIB)?;
            let format = image::ImageFormat::from_path(path).ok()?;
            let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(80 * MIB as u64);
            reader.limits(limits);
            let source = reader.decode().ok()?;
            let detail = Details::Image(source.width(), source.height());
            let pixels = source.thumbnail(WIDTH as u32, HEIGHT as u32).to_rgba8();
            let size = [pixels.width() as usize, pixels.height() as usize];
            Some(Picture { image: ColorImage::from_rgba_unmultiplied(size, &pixels), details: detail })
        }
        Kind::Model => geometry::model(root, path),
        Kind::Sound => None,
    }
}
