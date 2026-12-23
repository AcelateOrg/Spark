//! The slow half of the panel: the index, pictures and package changes, on a worker thread.

use std::collections::BTreeMap;
use std::path::PathBuf;

use eframe::egui::ColorImage;
use spark_project::packages::{self, Health, PackageInfo, Source};
use spark_project::registry::{self, Loaded};

/// Widest picture the panel keeps.
const WIDE: u32 = 480;

#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    /// The index and what is installed.
    Load,
    Picture(String),
    /// `name` or `name@version`.
    Add(String),
    AddFrom(Source),
    Update(Option<String>),
    Remove(String),
    Registry(String),
}

impl Task {
    /// Changes `game.toml` and files of the project.
    pub fn changes(&self) -> bool {
        !matches!(self, Task::Load | Task::Picture(_))
    }
}

/// A package of this game.
#[derive(Clone, Debug)]
pub struct Installed {
    pub version: String,
    pub health: Health,
    /// Added from the index: it can be updated.
    pub updates: bool,
    pub info: Option<PackageInfo>,
}

pub struct State {
    pub installed: BTreeMap<String, Installed>,
    pub source: String,
    pub index: Result<Loaded, String>,
}

pub struct Answer {
    pub task: Task,
    pub result: Result<(), String>,
    /// Everything as it is now; `None` after a picture.
    pub state: Option<Result<State, String>>,
    pub picture: Option<ColorImage>,
}

pub struct Shop {
    pub game: PathBuf,
    /// Folder of the pictures of the last index.
    pub pictures: PathBuf,
}

impl Shop {
    pub fn work(&mut self, task: Task) -> Answer {
        let mut answer = Answer { task, result: Ok(()), state: None, picture: None };
        let game = &self.game;
        answer.result = match &answer.task {
            Task::Picture(path) => {
                answer.picture = picture(&self.pictures.join(path));
                return answer;
            }
            Task::Load => Ok(()),
            Task::Add(spec) => packages::add_named(game, spec).map(|_| ()),
            Task::AddFrom(source) => packages::add_from(game, source.clone()).map(|_| ()),
            Task::Update(name) => packages::update(game, name.as_deref(), None).map(|_| ()),
            Task::Remove(name) => packages::remove(game, name),
            Task::Registry(source) => packages::set_registry(game, source),
        };
        let state = self.state();
        if let Ok(State { index: Ok(loaded), .. }) = &state {
            self.pictures.clone_from(&loaded.pictures);
        }
        answer.state = Some(state);
        answer
    }

    fn state(&self) -> Result<State, String> {
        let game = &self.game;
        let found = packages::read_access(game)?.installed()?;
        let declared = packages::declared(game)?;
        let one = |(name, health): (String, Health)| {
            let version = found.locks.iter().find(|l| l.name == name).map_or_else(String::new, |l| l.version.clone());
            let updates = declared.iter().any(|d| d.name == name && d.version.is_some());
            let info = packages::read_package(&game.join(packages::DIR).join(&name)).ok();
            (name, Installed { version, health, updates, info })
        };
        let installed = found.states.into_iter().map(one).collect();
        let source = registry::configured_source(game)?;
        // The placeholder leads nowhere: ask for an address instead of showing an error of the network.
        let index = if source == registry::DEFAULT_REGISTRY { Err(String::new()) } else { registry::load(game) };
        Ok(State { installed, source, index })
    }
}

fn picture(path: &std::path::Path) -> Option<ColorImage> {
    let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    // The file is from other people: a small file can ask for a huge picture.
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let small = reader.decode().ok()?.thumbnail(WIDE, WIDE).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw()))
}
