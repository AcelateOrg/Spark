//! The sheet that makes a new Tiled map: its kind of grid, its size and the picture its tiles come from.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText, Vec2};
use engine::tilegrid::{TileGrid, TileLayout};
use serde_json::json;

use super::{Atlas, CELL_LIMIT, PALETTE_BYTES, at, project_file};
use crate::i18n::{t, tf};
use crate::theme::{
    self,
    dialog::{self, Actions, Choice},
};
use crate::workspace::dialogs::valid_file_name;

pub(super) fn layout_name(layout: TileLayout) -> &'static str {
    match layout {
        TileLayout::Orthogonal => t("tile_shapes.orthogonal"),
        TileLayout::Isometric => t("tile_shapes.isometric"),
        TileLayout::Staggered => t("tile_shapes.staggered"),
        TileLayout::Hexagonal => t("tile_shapes.hexagonal"),
    }
}

pub(super) fn stagger_name(columns: bool, even: bool) -> &'static str {
    match (columns, even) {
        (false, false) => t("tile_shapes.rows_odd"),
        (false, true) => t("tile_shapes.rows_even"),
        (true, false) => t("tile_shapes.columns_odd"),
        (true, true) => t("tile_shapes.columns_even"),
    }
}

pub(in crate::workspace) struct Form {
    dir: PathBuf,
    name: String,
    layout: TileLayout,
    columns: u32,
    rows: u32,
    tile: [u32; 2],
    side: u32,
    stagger: (bool, bool),
    /// Project path of the picture with the tiles.
    image: String,
    art: [u32; 2],
    sheet: Option<egui::TextureHandle>,
    error: Option<String>,
}

impl Form {
    pub(in crate::workspace) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            name: "level.tmj".into(),
            layout: TileLayout::Orthogonal,
            columns: 32,
            rows: 24,
            tile: [16, 16],
            side: 0,
            stagger: (false, false),
            image: String::new(),
            art: [16, 16],
            sheet: None,
            error: None,
        }
    }

    pub(in crate::workspace) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Fills the form for a picture of the editor: `isometric|maps/iso.png|64x96`.
    pub(in crate::workspace) fn preset(&mut self, text: &str) {
        let mut parts = text.split('|');
        if let Some(layout) = parts.next().and_then(TileLayout::parse) {
            self.choose(layout);
        }
        if let Some(image) = parts.next() {
            self.load(image);
        }
        if let Some((w, h)) = parts.next().and_then(|s| s.split_once('x'))
            && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
        {
            self.art = [w, h];
        }
    }

    /// Sizes that usually go with a kind of grid.
    fn choose(&mut self, layout: TileLayout) {
        self.layout = layout;
        let same = self.art == self.tile;
        (self.tile, self.side) = match layout {
            TileLayout::Orthogonal => ([16, 16], 0),
            TileLayout::Isometric | TileLayout::Staggered => ([64, 32], 0),
            TileLayout::Hexagonal => ([56, 64], 32),
        };
        if same {
            self.art = self.tile;
        }
    }

    fn grid(&self) -> TileGrid {
        let tile = engine::Vec2::new(self.tile[0] as f32, self.tile[1] as f32);
        match self.layout {
            TileLayout::Orthogonal => TileGrid::square(tile),
            TileLayout::Isometric => TileGrid::isometric(tile, self.rows as usize),
            _ => TileGrid::staggered(self.layout, tile, self.stagger.0, self.stagger.1, self.side as f32),
        }
    }

    fn load(&mut self, image: &str) {
        self.image = image.to_owned();
        self.error = None;
        self.sheet = None;
    }

    /// The tiles of the picture, once it is known and large enough.
    fn atlas(&self) -> Option<Atlas> {
        let [w, h] = self.sheet.as_ref()?.size();
        let (columns, rows) = (w as u32 / self.art[0].max(1), h as u32 / self.art[1].max(1));
        (columns * rows > 0).then(|| Atlas {
            firstgid: 1,
            external: None,
            columns,
            tilecount: columns * rows,
            tilewidth: self.art[0],
            tileheight: self.art[1],
            image: self.image.clone(),
            margin: 0,
            spacing: 0,
            tileoffset: None,
        })
    }

    fn document(&self, root: &Path) -> Result<String, String> {
        let atlas = self.atlas().ok_or(t("tile_shapes.no_tiles"))?;
        let [w, h] = self.sheet.as_ref().map(|s| s.size()).unwrap_or_default();
        // Paths in a map are relative to the map.
        let from = self.dir.strip_prefix(root).unwrap_or(&self.dir);
        let from: Vec<_> = from.iter().map(|p| p.to_string_lossy()).collect();
        let to: Vec<&str> = self.image.split('/').collect();
        let common = from.iter().zip(&to[..to.len() - 1]).take_while(|(a, b)| a == *b).count();
        let image = std::iter::repeat_n("..", from.len() - common).chain(to[common..].iter().copied()).collect::<Vec<_>>().join("/");
        let stem = Path::new(&self.image).file_stem().unwrap_or_default().to_string_lossy();
        let cells = vec![0; (self.columns * self.rows) as usize];
        let mut map = json!({
            "type": "map", "version": "1.10", "tiledversion": "1.11.0", "orientation": self.layout.name(), "renderorder": "right-down",
            "infinite": false, "width": self.columns, "height": self.rows, "tilewidth": self.tile[0], "tileheight": self.tile[1],
            "nextlayerid": 2, "nextobjectid": 1, "compressionlevel": -1,
            "tilesets": [{
                "firstgid": 1, "name": stem, "image": image, "imagewidth": w, "imageheight": h, "margin": 0, "spacing": 0,
                "tilewidth": atlas.tilewidth, "tileheight": atlas.tileheight, "columns": atlas.columns, "tilecount": atlas.tilecount,
            }],
            "layers": [{
                "id": 1, "type": "tilelayer", "name": "Ground", "x": 0, "y": 0, "width": self.columns, "height": self.rows,
                "opacity": 1, "visible": true, "data": cells,
            }],
        });
        if self.layout.staggers() {
            map["staggeraxis"] = (if self.stagger.0 { "x" } else { "y" }).into();
            map["staggerindex"] = (if self.stagger.1 { "even" } else { "odd" }).into();
        }
        if self.layout == TileLayout::Hexagonal {
            map["hexsidelength"] = self.side.into();
        }
        serde_json::to_string(&map).map_err(|e| e.to_string())
    }

    fn save(&self, root: &Path) -> Result<PathBuf, String> {
        let mut name = self.name.trim().to_owned();
        if !name.to_ascii_lowercase().ends_with(".tmj") {
            name.push_str(".tmj");
        }
        if name.len() == 4 || !valid_file_name(&name) {
            return Err(t("dialog.bad_name").into());
        }
        let target = self.dir.join(&name);
        if target.exists() {
            return Err(tf("dialog.exists", &[("name", &name)]));
        }
        let text = self.document(root)?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
            .map_err(|e| e.to_string())?;
        Ok(target)
    }

    /// `Some(None)` closes the sheet, `Some(Some(path))` also opens the new map.
    pub(in crate::workspace) fn ui(&mut self, ui: &mut egui::Ui, root: &Path) -> Option<Option<PathBuf>> {
        if self.sheet.is_none() && !self.image.is_empty() && self.error.is_none() {
            match project_file(&root.join(&self.image), root).and_then(|file| Atlas::decode(&file, PALETTE_BYTES)) {
                Ok(image) => self.sheet = Some(ui.ctx().load_texture(&self.image, image, egui::TextureOptions::NEAREST)),
                Err(e) => self.error = Some(e),
            }
        }
        dialog::body(ui, 470.0, |ui| {
            let number = |ui: &mut egui::Ui, value: &mut u32, most: u32| {
                ui.add(egui::DragValue::new(value).range(1..=most).speed(0.2));
            };
            let pair = |ui: &mut egui::Ui, value: &mut [u32; 2], most: u32| {
                number(ui, &mut value[0], most);
                ui.label("×");
                number(ui, &mut value[1], most);
            };
            theme::form_row(ui, t("welcome.name"), |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(240.0));
            });
            theme::form_row(ui, t("tile_shapes.layout"), |ui| {
                for layout in TileLayout::ALL {
                    if ui.selectable_label(self.layout == layout, layout_name(layout)).clicked() && self.layout != layout {
                        self.choose(layout);
                    }
                }
            });
            if self.layout.staggers() {
                theme::form_row(ui, t("tile_shapes.stagger"), |ui| {
                    egui::ComboBox::from_id_salt("map-stagger")
                        .width(240.0)
                        .selected_text(stagger_name(self.stagger.0, self.stagger.1))
                        .show_ui(ui, |ui| {
                            for way in [(false, false), (false, true), (true, false), (true, true)] {
                                ui.selectable_value(&mut self.stagger, way, stagger_name(way.0, way.1));
                            }
                        });
                });
            }
            theme::form_row(ui, t("tile_shapes.size"), |ui| {
                number(ui, &mut self.columns, 2048);
                ui.label("×");
                number(ui, &mut self.rows, 2048);
            });
            theme::form_row(ui, t("tile_shapes.cell"), |ui| {
                pair(ui, &mut self.tile, 1024);
                if self.layout == TileLayout::Hexagonal {
                    ui.label(t("tile_shapes.side"));
                    ui.add(egui::DragValue::new(&mut self.side).range(0..=self.tile[usize::from(!self.stagger.0)]).speed(0.2));
                }
            });
            theme::form_row(ui, t("tile_shapes.image"), |ui| {
                let shown = if self.image.is_empty() { t("tile_shapes.pick_image") } else { self.image.as_str() };
                let mut chosen = None;
                egui::ComboBox::from_id_salt("map-image").width(280.0).selected_text(shown).truncate().show_ui(ui, |ui| {
                    let files = crate::project_index::Snapshot::read(ui.ctx(), root).unwrap_or_default();
                    let is_image = |p: &&String| {
                        matches!(crate::workspace::assets::kind(Path::new(p.as_str())), Some(crate::workspace::assets::Kind::Image))
                    };
                    for path in files.paths.iter().filter(is_image) {
                        if ui.selectable_label(self.image == *path, path).clicked() {
                            chosen = Some(path.clone());
                        }
                    }
                });
                if let Some(image) = chosen {
                    self.load(&image);
                }
            });
            theme::form_row(ui, t("tile_shapes.art"), |ui| {
                pair(ui, &mut self.art, 4096);
                if let Some(atlas) = self.atlas() {
                    ui.weak(tf("tile_shapes.count", &[("n", &atlas.tilecount)]));
                }
            });
            self.preview(ui);
            let problem = self.error.clone().or_else(|| {
                (self.columns as usize * self.rows as usize > CELL_LIMIT).then(|| tf("tile_shapes.too_many", &[("n", &CELL_LIMIT)]))
            });
            if let Some(problem) = problem {
                ui.add(egui::Label::new(RichText::new(problem).color(theme::ERROR)).wrap());
            }
        });
        let ready = !self.name.trim().is_empty() && self.atlas().is_some() && self.columns as usize * self.rows as usize <= CELL_LIMIT;
        match Actions::new(t("dialog.create")).enabled(ready).show(ui) {
            Choice::Primary => match self.save(root) {
                Ok(path) => Some(Some(path)),
                Err(e) => {
                    self.error = Some(e);
                    None
                }
            },
            Choice::Cancel => Some(None),
            _ => None,
        }
    }

    /// A corner of the map with its first tiles, to see at once whether the sizes fit the picture.
    fn preview(&self, ui: &mut egui::Ui) {
        let (frame, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 170.0), egui::Sense::hover());
        let painter = ui.painter_at(frame);
        painter.rect_filled(frame, 4.0, theme::SURFACE);
        let mut grid = self.grid();
        let (columns, rows) = if self.layout == TileLayout::Orthogonal { (9, 5) } else { (6, 5) };
        if self.layout == TileLayout::Isometric {
            grid = TileGrid::isometric(grid.tile(), rows);
        }
        let atlas = self.atlas();
        let (lo, hi) = atlas.as_ref().map_or((engine::Vec2::ZERO, grid.tile()), |a| grid.reach_of(a.size(), engine::Vec2::ZERO));
        let last = (columns as i64 - 1, rows as i64 - 1);
        let (min, max) = grid.span((0, 0), last);
        let (min, max) = (min + lo, max + hi - grid.tile());
        let zoom = ((frame.size() - Vec2::splat(12.0)) / at(max - min)).min_elem().min(4.0);
        let origin = frame.center() - at((min + max) * 0.5) * zoom;
        let mut mesh = self.sheet.as_ref().map(|s| (egui::Mesh::with_texture(s.id()), s.size_vec2()));
        let cells: Vec<_> = grid.visible(min, max, Some(((0, 0), last))).into_iter().flat_map(|run| run.cells()).collect();
        for (i, &cell) in cells.iter().enumerate() {
            if let (Some(atlas), Some((mesh, size))) = (&atlas, &mut mesh) {
                let place = origin + at(grid.origin(cell)) * zoom;
                atlas.tile(mesh, *size, &grid, (place, zoom), 1 + i as u32 * 7 % atlas.tilecount, Color32::WHITE);
            }
        }
        if let Some((mesh, _)) = mesh {
            painter.add(mesh);
        }
        for cell in cells {
            let points = grid.outline(cell).into_iter().map(|p| origin + at(p) * zoom).collect();
            painter.add(egui::Shape::closed_line(points, (1.0, theme::ACCENT.gamma_multiply(0.7))));
        }
    }
}
