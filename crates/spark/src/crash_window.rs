//! The window a player sees after a crash: what happened, the report, and a way back into the game.
//!
//! The crashed process cannot be trusted to draw anything, so it starts the same executable once more with
//! [`REPORT`] set and ends. The new process notices the variable before it looks at anything else ([`run_if_asked`]).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use spark_core::canvas::{Align, SpriteParams, TextParams};
use spark_core::ui::Rect;
use spark_core::{Color, Game, ImageData, Key, TextureId, Vec2, World, vec2};

use crate::App;

/// The report to show.
const REPORT: &str = "SPARK_CRASH_REPORT";
/// Name of the game.
const GAME: &str = "SPARK_CRASH_GAME";
/// Its command line, for the restart.
const ARGS: &str = "SPARK_CRASH_ARGS";
const SEPARATOR: &str = "\u{1f}";

const MARK: &[u8] = include_bytes!("../assets/spark-mark.png");
const SIZE: (u32, u32) = (820, 560);

// The colors of the editor (`spark-editor/src/theme.rs`).
const ACCENT: Color = Color::hex(0xff984f);
const ACCENT_HOVER: Color = Color::hex(0xffb477);
const BG: Color = Color::hex(0x17181a);
const PANEL: Color = Color::hex(0x232427);
const SURFACE: Color = Color::hex(0x303135);
const INPUT_BG: Color = Color::hex(0x191a1c);
const RAISED: Color = Color::hex(0x414348);
const BORDER: Color = Color::hex(0x37393d);
const TEXT: Color = Color::hex(0xe9e9eb);
const TEXT_DIM: Color = Color::hex(0xbcbec4);
const TEXT_FAINT: Color = Color::hex(0xa0a2aa);
const ERROR: Color = Color::hex(0xf06464);
const INK: Color = Color::hex(0x1b130d);

static SHOWN: OnceLock<PathBuf> = OnceLock::new();

/// True in the process that shows the report: when it fails too, the system's own message box is what is left.
pub(crate) fn is_this() -> bool {
    SHOWN.get().is_some()
}

/// Starts the window for the report at `report`. False when that did not work.
pub(crate) fn open(report: &Path) -> bool {
    if is_this() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = Command::new(exe);
    cmd.env(REPORT, report)
        .env(GAME, spark_core::paths::game_name().unwrap_or_default())
        .env(ARGS, args.join(SEPARATOR))
        // Whoever reads the output of the game must see it end.
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().is_ok()
}

/// Shows the report this process was started for and exits; returns at once in every other process. [`App::new`] calls
/// it. A program that does something else with its command line first calls it at the top of `main`.
pub fn run_if_asked() {
    let Some(path) = std::env::var_os(REPORT).map(PathBuf::from) else { return };
    if SHOWN.set(path.clone()).is_err() {
        return;
    }
    let report = std::fs::read_to_string(&path).unwrap_or_default();
    let game = std::env::var(GAME).ok().filter(|g| !g.is_empty()).unwrap_or_else(|| "Spark".into());
    let words = Words::pick();
    let mut app = App::new(game.clone()).size(SIZE.0, SIZE.1).fps_in_title(false).max_fps(Some(60.0)).dialog();
    if let Some(mark) = mark() {
        app = app.icon(mark);
    }
    app.run(CrashWindow::new(path, &report, game, words));
    std::process::exit(0);
}

fn mark() -> Option<ImageData> {
    let image = image::load_from_memory(MARK).ok()?.to_rgba8();
    Some(ImageData::new(image.width(), image.height(), image.into_raw()))
}

/// Starts the game again as it was started.
fn restart() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args = std::env::var(ARGS).unwrap_or_default();
    let args = args.split(SEPARATOR).filter(|a| !a.is_empty());
    Command::new(exe).args(args).env_remove(REPORT).env_remove(GAME).env_remove(ARGS).spawn().is_ok()
}

fn open_folder(file: &Path) {
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        // Explorer reads its own quotes.
        Command::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn()
    };
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg("-R").arg(file).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let result = Command::new("xdg-open").arg(file.parent().unwrap_or(file)).spawn();
    if let Err(e) = result {
        log::warn!("cannot open the folder: {e}");
    }
}

struct Words {
    crashed: &'static str,
    what: &'static str,
    tabs: [&'static str; 3],
    copy: &'static str,
    copied: &'static str,
    folder: &'static str,
    close: &'static str,
    restart: &'static str,
    empty: &'static str,
}

impl Words {
    fn pick() -> &'static Self {
        const EN: Words = Words {
            crashed: "the game has crashed",
            what: "An error stopped the game. The report below is saved on this computer and was not sent anywhere.",
            tabs: ["Call stack", "System", "Log"],
            copy: "Copy report",
            copied: "Copied",
            folder: "Show file",
            close: "Close",
            restart: "Restart game",
            empty: "Nothing was recorded here.",
        };
        const RU: Words = Words {
            crashed: "игра аварийно завершилась",
            what: "Игру остановила ошибка. Отчёт ниже сохранён на этом компьютере и никуда не отправлялся.",
            tabs: ["Стек вызовов", "Система", "Журнал"],
            copy: "Скопировать отчёт",
            copied: "Скопировано",
            folder: "Показать файл",
            close: "Закрыть",
            restart: "Перезапустить игру",
            empty: "Здесь ничего не записано.",
        };
        let locale = sys_locale::get_locale().unwrap_or_default().to_ascii_lowercase();
        if locale.starts_with("ru") { &RU } else { &EN }
    }
}

struct CrashWindow {
    words: &'static Words,
    path: PathBuf,
    report: String,
    game: String,
    message: String,
    tabs: [Vec<String>; 3],
    tab: usize,
    mark: Option<TextureId>,
    /// Pixels of the screen per point.
    scale: f32,
    /// Seconds "Copied" still stands on the button.
    copied: f32,
}

impl CrashWindow {
    fn new(path: PathBuf, report: &str, game: String, words: &'static Words) -> Self {
        // See `spark_core::crash::report` for the layout.
        let (head, log) = report.split_once("\nLast lines of the log:\n").unwrap_or((report, ""));
        let (head, stack) = head.split_once("\nCall stack:\n").unwrap_or((head, ""));
        let (message, system) = head.split_once("\n\nsystem: ").unwrap_or((head, ""));
        let message = message.split_once("\n\n").map_or(message, |(_, m)| m).trim().to_string();
        let engine = report.lines().next().unwrap_or_default().trim_end_matches(" stopped with an error:");
        let system = if system.is_empty() { String::new() } else { format!("engine: {engine}\nsystem: {system}") };
        let lines = |t: &str| t.lines().map(|l| l.replace('\t', "    ")).skip_while(|l| l.trim().is_empty()).collect();
        let tabs: [Vec<String>; 3] = [lines(stack), lines(&system), lines(log)];
        // An error without a stack has more to say in its log.
        let tab = if tabs[0].is_empty() { 2 } else { 0 };
        Self { words, path, report: report.to_string(), game, message, tabs, tab, mark: None, scale: 0.0, copied: 0.0 }
    }

    /// A button in the colors of the editor; `main` is the one Enter presses.
    fn button(world: &mut World, id: u64, rect: Rect, text: &str, main: bool) -> bool {
        let style = &mut world.ui.style;
        (style.widget, style.widget_hover, style.widget_pressed, style.border, style.text) =
            if main { (ACCENT, ACCENT_HOVER, ACCENT, ACCENT, INK) } else { (SURFACE, RAISED, INPUT_BG, BORDER, TEXT) };
        world.ui.button(&mut world.canvas, id, rect, text)
    }
}

/// Width of a button for its text.
fn wide(world: &mut World, text: &str) -> f32 {
    (world.ui.measure(&mut world.canvas, text, 13.0).x + 28.0).ceil()
}

impl Game for CrashWindow {
    fn start(&mut self, world: &mut World) {
        self.mark = mark().map(|m| world.assets.add_texture(m));
        let style = &mut world.ui.style;
        style.focus = Color::hex(0x8bc6ff);
        style.button_text_size = 13.0;
        style.radius = 3.0;
        style.transition = 0.08;
        style.track = INPUT_BG;
        style.fill = RAISED;
        style.fill_hover = SURFACE;
        // A minimum keeps the layout whole.
        world.window.min_size = Some((620, 420));
    }

    fn draw(&mut self, world: &mut World) {
        let (_, height) = world.canvas.output_size();
        if self.scale == 0.0 && height > 0 {
            self.scale = height as f32 / SIZE.1 as f32;
        }
        // Points stay points when the window grows.
        world.canvas.virtual_height = (height as f32 / self.scale.max(0.1)).max(1.0);
        let size = world.canvas.size();
        let words = self.words;
        self.copied -= world.time.unscaled_dt;

        let c = &mut world.canvas;
        let text = |size: f32, color: Color| TextParams { size, color, ..Default::default() };
        c.rect(Vec2::ZERO, size, BG, Align::TOP_LEFT);

        // Header
        c.rect(Vec2::ZERO, vec2(size.x, 76.0), PANEL, Align::TOP_LEFT);
        c.rect(vec2(0.0, 75.0), vec2(size.x, 1.0), BORDER, Align::TOP_LEFT);
        if let Some(mark) = self.mark {
            let look = SpriteParams { size: Some(vec2(36.0, 36.0)), color: ACCENT, align: Align::CENTER, ..Default::default() };
            c.sprite(mark, (64, 64), vec2(38.0, 38.0), &look);
        }
        c.text(&format!("{}: {}", self.game, words.crashed), vec2(70.0, 14.0), &text(19.0, TEXT));
        c.text(words.what, vec2(70.0, 42.0), &text(12.5, TEXT_DIM));

        // What happened
        let wrap = TextParams { width: Some(size.x - 60.0), ..text(13.5, TEXT) };
        let tall = c.measure_text(&self.message, &wrap).y.clamp(20.0, 96.0);
        let shown = Rect::new(16.0, 92.0, size.x - 32.0, tall + 22.0);
        c.rect(vec2(shown.x, shown.y), vec2(shown.w, shown.h), PANEL, Align::TOP_LEFT);
        c.rect(vec2(shown.x, shown.y), vec2(3.0, shown.h), ERROR, Align::TOP_LEFT);
        let clip = c.set_clip(Some([shown.x, shown.y, shown.x + shown.w, shown.y + shown.h]));
        c.text(&self.message, vec2(shown.x + 16.0, shown.y + 11.0), &wrap);
        c.set_clip(clip);

        // Tabs
        let mut x = 16.0;
        let top = shown.y + shown.h + 14.0;
        for (i, name) in words.tabs.iter().enumerate() {
            let w = wide(world, name);
            let on = self.tab == i;
            let style = &mut world.ui.style;
            (style.widget, style.widget_hover, style.widget_pressed, style.border, style.text) =
                (if on { PANEL } else { BG }, PANEL, PANEL, if on { BORDER } else { BG }, if on { TEXT } else { TEXT_FAINT });
            if world.ui.button(&mut world.canvas, 10 + i as u64, Rect::new(x, top, w, 28.0), name) {
                self.tab = i;
            }
            if on {
                let layer = world.canvas.layer();
                world.canvas.set_layer(spark_core::canvas::Layer::Ui);
                world.canvas.rect(vec2(x, top), vec2(w, 2.0), ACCENT, Align::TOP_LEFT);
                world.canvas.set_layer(layer);
            }
            x += w + 2.0;
        }

        // The report itself
        let area = Rect::new(16.0, top + 28.0, size.x - 32.0, (size.y - top - 28.0 - 92.0).max(40.0));
        world.canvas.rect(vec2(area.x, area.y), vec2(area.w, area.h), INPUT_BG, Align::TOP_LEFT);
        world.canvas.rect_line(vec2(area.x, area.y), vec2(area.w, area.h), 1.0, BORDER, Align::TOP_LEFT);
        let inner = Rect::new(area.x + 1.0, area.y + 1.0, area.w - 2.0, area.h - 2.0);
        const LINE: f32 = 18.0;
        let lines = &self.tabs[self.tab];
        let offset = world.ui.begin_scroll(&mut world.canvas, 20 + self.tab as u64, inner, lines.len() as f32 * LINE + 16.0);
        let first = (offset / LINE) as usize;
        for (i, line) in lines.iter().enumerate().skip(first).take((inner.h / LINE) as usize + 2) {
            let color = if line.starts_with("[ERROR") {
                ERROR
            } else if line.trim_start().starts_with("at ") {
                TEXT_FAINT
            } else {
                TEXT_DIM
            };
            world.canvas.text(line, vec2(inner.x + 12.0, inner.y + 8.0 + i as f32 * LINE - offset), &text(12.5, color));
        }
        if lines.is_empty() {
            world.canvas.text(words.empty, vec2(inner.x + 12.0, inner.y + 8.0), &text(12.5, TEXT_FAINT));
        }
        world.ui.end_scroll(&mut world.canvas);

        // Where the file is, and the buttons
        let path = self.path.display().to_string();
        world.canvas.text(&path, vec2(16.0, size.y - 82.0), &text(11.5, TEXT_FAINT));
        world.canvas.rect(vec2(0.0, size.y - 56.0), vec2(size.x, 56.0), PANEL, Align::TOP_LEFT);
        world.canvas.rect(vec2(0.0, size.y - 56.0), vec2(size.x, 1.0), BORDER, Align::TOP_LEFT);
        let y = size.y - 43.0;
        let copy = if self.copied > 0.0 { words.copied } else { words.copy };
        let w = wide(world, words.copy);
        if Self::button(world, 1, Rect::new(16.0, y, w, 30.0), copy, false) {
            world.ui.set_clipboard(self.report.clone());
            self.copied = 1.5;
        }
        let folder = wide(world, words.folder);
        if Self::button(world, 2, Rect::new(24.0 + w, y, folder, 30.0), words.folder, false) {
            open_folder(&self.path);
        }
        let (again, close) = (wide(world, words.restart), wide(world, words.close));
        let right = size.x - 16.0 - again;
        if Self::button(world, 3, Rect::new(right - 8.0 - close, y, close, 30.0), words.close, false) || world.input.pressed(Key::Escape) {
            world.quit();
        }
        if Self::button(world, 4, Rect::new(right, y, again, 30.0), words.restart, true) && restart() {
            world.quit();
        }
    }
}
