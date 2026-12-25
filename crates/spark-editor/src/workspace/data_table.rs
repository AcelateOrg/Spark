//! A data file (`*.data.toml`) as a table to fill in: cells are typed into and pasted from a spreadsheet, the inspector
//! shows the selected row or the settings of a column.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Pos2, Rect, RichText, Sense, StrokeKind, Vec2, pos2, vec2};
use engine::data_file::{self, Column, ColumnKind, DataFile, Row};
use engine::ui_file::get;
use engine::{Color, ColorStop, Ease};
use spark_reflect::{ReflectEnum, Value};

use super::file_view::FileView;
use super::interface::{choice, color, float, number, text};
use crate::i18n::{t, tf};
use crate::scene::inspector::curves::{Range, curve_view, gradient_view};
use crate::theme::{self, icon};

const HISTORY: usize = 100;
const LINE: f32 = 26.0;
const HEAD: f32 = 30.0;
const IDS: f32 = 150.0;
/// Room for the button that adds a column.
const MORE: f32 = 40.0;

pub(super) fn is_data(path: &Path) -> bool {
    data_file::is_data_file(path)
}

/// What a new file starts with.
pub(super) fn empty() -> String {
    let column = |name: &str, kind| Column { name: name.into(), kind, ..Default::default() };
    let cells = vec![("name".to_string(), Value::Str(t("data.first").into())), ("price".to_string(), Value::Int(10))];
    let columns = vec![column("name", ColumnKind::Text), column("price", ColumnKind::Number)];
    DataFile { columns, rows: vec![Row { id: "item_1".into(), cells }] }.write()
}

/// `column` 0 is the id, 1 the first column of the file.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cell {
    row: usize,
    column: usize,
}

/// An edit that waits until the file is not borrowed any more.
enum Edit {
    /// Cells of columns and what they hold now; with a name the steps of a gesture are one undo.
    Cells(Vec<(Cell, Option<Value>)>, Option<String>),
    Id(usize, String),
    AddRow(usize),
    CopyRows(Vec<usize>),
    RemoveRows(Vec<usize>),
    MoveRow(usize, isize),
    AddColumn(usize),
    RemoveColumn(usize),
    MoveColumn(usize, isize),
    Column(usize, Box<Column>),
    Sort(usize, bool),
    Paste(String),
}

#[derive(Default)]
pub(super) struct DataEditor {
    as_text: bool,
    file: DataFile,
    /// Text the file was read from or written to.
    seen: Option<String>,
    error: Option<String>,
    undo: Vec<DataFile>,
    redo: Vec<DataFile>,
    gesture: Option<String>,
    /// The corner of the selection that moves, and the one that stays.
    cursor: Option<Cell>,
    anchor: Option<Cell>,
    /// The column whose settings the inspector shows.
    column: Option<usize>,
    /// What is typed into the cell of the cursor; true until it has the focus.
    typing: Option<(String, bool)>,
    /// Why the last typed text was not taken.
    complaint: Option<String>,
    filter: String,
    widths: HashMap<String, f32>,
    problems: HashMap<(usize, usize), String>,
    /// Ids in other data files, by path.
    others: HashMap<String, Option<Vec<String>>>,
    reveal: bool,
    root: PathBuf,
}

// ---- a cell as text ----------------------------------------------------------------------------

fn plain(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::List(l) => l.iter().map(plain).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// What a cell looks like when it is typed or copied.
fn cell_text(column: &Column, v: &Value) -> String {
    let one = |v: &Value| match (column.kind, v) {
        (ColumnKind::Vector | ColumnKind::Curve | ColumnKind::Gradient, Value::List(l)) => {
            l.iter().map(plain).collect::<Vec<_>>().join(", ")
        }
        _ => plain(v),
    };
    match v {
        Value::List(items) if column.list => items.iter().map(one).collect::<Vec<_>>().join("; "),
        v => one(v),
    }
}

fn read_number(text: &str) -> Result<Value, String> {
    // Spreadsheets of half the world write 1,5.
    let text = if text.contains('.') { text.to_owned() } else { text.replace(',', ".") };
    if let Ok(i) = text.parse::<i64>() {
        return Ok(Value::Int(i));
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite()).map(Value::Float).ok_or_else(|| tf("data.not_number", &[("text", &text)]))
}

fn read_one(column: &Column, text: &str) -> Result<Value, String> {
    let text = text.trim();
    let parts = |separator: &str| text.split(separator).map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let value = match column.kind {
        ColumnKind::Text | ColumnKind::Choice | ColumnKind::File | ColumnKind::Row | ColumnKind::Color => Value::Str(text.into()),
        ColumnKind::Number | ColumnKind::Integer => read_number(text)?,
        ColumnKind::Switch => Value::Bool(match text.to_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "да" | "истина" => true,
            "false" | "0" | "no" | "off" | "нет" | "ложь" => false,
            _ => return Err(tf("data.not_switch", &[("text", &text)])),
        }),
        ColumnKind::Vector => Value::List(parts(",").iter().map(|p| read_number(p)).collect::<Result<_, _>>()?),
        ColumnKind::Curve | ColumnKind::Gradient => {
            let point = |p: &String| {
                let (at, value) = p.split_once(' ').ok_or_else(|| tf("data.not_point", &[("text", p)]))?;
                let value = if column.kind == ColumnKind::Curve { read_number(value.trim())? } else { Value::Str(value.trim().into()) };
                Ok(Value::List(vec![read_number(at)?, value]))
            };
            Value::List(parts(",").iter().map(point).collect::<Result<_, String>>()?)
        }
    };
    Ok(value)
}

/// `None` is an empty cell.
fn read_cell(column: &Column, text: &str) -> Result<Option<Value>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = if column.list {
        let items = text.split(';').map(str::trim).filter(|p| !p.is_empty());
        Value::List(items.map(|p| read_one(column, p)).collect::<Result<_, _>>()?)
    } else {
        read_one(column, text)?
    };
    column.check(&value).map(|()| Some(value))
}

fn width(column: &Column) -> f32 {
    match column.kind {
        _ if column.list => 180.0,
        ColumnKind::Number | ColumnKind::Integer => 90.0,
        ColumnKind::Switch => 74.0,
        ColumnKind::Color => 112.0,
        ColumnKind::Text | ColumnKind::File => 180.0,
        _ => 130.0,
    }
}

fn kind_name(kind: ColumnKind) -> &'static str {
    match kind {
        ColumnKind::Text => t("data.kind_text"),
        ColumnKind::Number => t("data.kind_number"),
        ColumnKind::Integer => t("data.kind_integer"),
        ColumnKind::Switch => t("data.kind_switch"),
        ColumnKind::Choice => t("data.kind_choice"),
        ColumnKind::Color => t("data.kind_color"),
        ColumnKind::Vector => t("data.kind_vector"),
        ColumnKind::Curve => t("data.kind_curve"),
        ColumnKind::Gradient => t("data.kind_gradient"),
        ColumnKind::File => t("data.kind_file"),
        ColumnKind::Row => t("data.kind_row"),
    }
}

/// A name nobody has: `item_3` after `item_2`.
fn free_name(like: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = like.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_');
    let base = if base.is_empty() { "item" } else { base };
    (1..).map(|n| format!("{base}_{n}")).find(|name| !taken(name)).unwrap_or_default()
}

// ---- the editor --------------------------------------------------------------------------------

impl DataEditor {
    /// Reads the text again when something else changed it.
    fn sync(&mut self, text: &str) {
        if self.seen.as_deref() == Some(text) {
            return;
        }
        self.seen = Some(text.to_owned());
        match DataFile::parse(text) {
            Ok(file) => {
                self.file = file;
                self.error = None;
                self.look();
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Finds what is wrong, and lets go of what is not there any more.
    fn look(&mut self) {
        let (rows, columns) = (self.file.rows.len(), self.file.columns.len());
        let gone = |c: &Option<Cell>| c.is_some_and(|c| c.row >= rows || c.column > columns);
        if gone(&self.cursor) || gone(&self.anchor) {
            (self.cursor, self.anchor, self.typing) = (None, None, None);
        }
        self.column = self.column.filter(|c| *c < columns);
        let mut problems = HashMap::new();
        for p in self.file.problems() {
            let place =
                if p.column.is_empty() { 0 } else { self.file.columns.iter().position(|c| c.name == p.column).map_or(0, |c| c + 1) };
            problems.entry((p.row, place)).or_insert(p.message);
        }
        for (i, column) in self.file.columns.clone().iter().enumerate() {
            if column.kind != ColumnKind::Row || column.of.is_empty() {
                continue;
            }
            let Some(ids) = self.ids(&column.of) else {
                problems.extend((0..rows).map(|row| ((row, i + 1), tf("data.no_file", &[("file", &column.of)]))));
                continue;
            };
            for (row, line) in self.file.rows.iter().enumerate() {
                let named = match get(&line.cells, &column.name) {
                    Some(Value::List(items)) => items.iter().map(plain).collect(),
                    Some(v) => vec![plain(v)],
                    None => Vec::new(),
                };
                if let Some(id) = named.iter().find(|id| !id.is_empty() && !ids.contains(id)) {
                    problems.entry((row, i + 1)).or_insert_with(|| tf("data.no_row", &[("id", id), ("file", &column.of)]));
                }
            }
        }
        self.problems = problems;
    }

    /// Ids of a data file, or of this one; `None` when it cannot be read.
    fn ids(&mut self, of: &str) -> Option<Vec<String>> {
        if of.is_empty() {
            return Some(self.file.rows.iter().map(|r| r.id.clone()).collect());
        }
        let full = self.root.join(of);
        let read = || {
            let file = DataFile::parse(&std::fs::read_to_string(full).ok()?).ok()?;
            Some(file.rows.into_iter().map(|r| r.id).collect())
        };
        self.others.entry(of.to_owned()).or_insert_with(read).clone()
    }

    fn write(&mut self, text: &mut String) {
        *text = self.file.write();
        self.seen = Some(text.clone());
        self.look();
    }

    fn remember(&mut self, gesture: Option<String>) {
        if gesture.is_none() || self.gesture != gesture {
            if self.undo.len() >= HISTORY {
                self.undo.remove(0);
            }
            self.undo.push(self.file.clone());
            self.redo.clear();
        }
        self.gesture = gesture;
    }

    fn go(&mut self, cell: Cell, extend: bool) {
        self.cursor = Some(cell);
        if !extend || self.anchor.is_none() {
            self.anchor = Some(cell);
        }
        self.column = None;
        self.typing = None;
        self.reveal = true;
    }

    fn apply(&mut self, edit: Edit, text: &mut String) {
        match edit {
            Edit::Cells(cells, gesture) => {
                self.remember(gesture);
                self.put(cells);
            }
            Edit::Id(row, id) => {
                if self.file.rows.get(row).is_none_or(|r| r.id == id) {
                    return;
                }
                self.remember(None);
                self.file.rename_row(row, &id);
            }
            Edit::AddRow(at) => {
                self.remember(None);
                let like = at.checked_sub(1).and_then(|i| self.file.rows.get(i)).map_or("item", |r| r.id.as_str());
                let id = free_name(like, |n| self.file.row(n).is_some());
                let at = at.min(self.file.rows.len());
                self.file.rows.insert(at, Row { id, cells: Vec::new() });
                self.filter.clear();
                self.go(Cell { row: at, column: 0 }, false);
            }
            Edit::CopyRows(rows) => {
                let Some(&last) = rows.last() else { return };
                self.remember(None);
                for (n, row) in rows.iter().enumerate() {
                    let mut copy = self.file.rows[*row].clone();
                    copy.id = free_name(&copy.id, |n| self.file.row(n).is_some());
                    self.file.rows.insert(last + 1 + n, copy);
                }
                self.go(Cell { row: last + 1, column: 0 }, false);
            }
            Edit::RemoveRows(rows) => {
                self.remember(None);
                for row in rows.iter().rev().filter(|r| **r < self.file.rows.len()).copied().collect::<Vec<_>>() {
                    self.file.rows.remove(row);
                }
                let left = self.file.rows.len();
                let row = rows.first().copied().unwrap_or(0).min(left.saturating_sub(1));
                (self.cursor, self.anchor, self.typing) = (None, None, None);
                if left > 0 {
                    self.go(Cell { row, column: 0 }, false);
                }
            }
            Edit::MoveRow(row, by) => {
                let Some(to) = row.checked_add_signed(by).filter(|to| *to < self.file.rows.len()) else { return };
                self.remember(None);
                self.file.rows.swap(row, to);
                let column = self.cursor.map_or(0, |c| c.column);
                self.go(Cell { row: to, column }, false);
            }
            Edit::AddColumn(at) => {
                self.remember(None);
                let name = free_name("column", |n| self.file.column(n).is_some());
                let at = at.min(self.file.columns.len());
                self.file.columns.insert(at, Column { name, ..Default::default() });
                (self.cursor, self.anchor, self.column) = (None, None, Some(at));
            }
            Edit::RemoveColumn(at) => {
                self.remember(None);
                let name = self.file.columns.remove(at).name;
                self.file.rows.iter_mut().for_each(|r| r.cells.retain(|(n, _)| *n != name));
                (self.cursor, self.anchor, self.column) = (None, None, None);
            }
            Edit::MoveColumn(at, by) => {
                let Some(to) = at.checked_add_signed(by).filter(|to| *to < self.file.columns.len()) else { return };
                self.remember(None);
                self.file.columns.swap(at, to);
                self.file.arrange();
                self.column = Some(to);
            }
            Edit::Column(at, column) => self.change_column(at, *column),
            Edit::Sort(at, down) => {
                self.remember(None);
                let column = at.checked_sub(1).and_then(|i| self.file.columns.get(i)).cloned();
                self.file.rows.sort_by(|a, b| {
                    let order = match &column {
                        None => a.id.cmp(&b.id),
                        Some(c) => {
                            let value = |r: &Row| get(&r.cells, &c.name).cloned().unwrap_or_else(|| c.usual());
                            let (a, b) = (value(a), value(b));
                            match (number(&a), number(&b)) {
                                (Some(a), Some(b)) => a.total_cmp(&b),
                                _ => plain(&a).to_lowercase().cmp(&plain(&b).to_lowercase()),
                            }
                        }
                    };
                    if down { order.reverse() } else { order }
                });
                (self.cursor, self.anchor) = (None, None);
            }
            Edit::Paste(copied) => self.paste(&copied),
        }
        self.write(text);
    }

    fn put(&mut self, cells: Vec<(Cell, Option<Value>)>) {
        for (cell, value) in cells {
            let Some(name) = cell.column.checked_sub(1).and_then(|c| self.file.columns.get(c)).map(|c| c.name.clone()) else { continue };
            let Some(row) = self.file.rows.get_mut(cell.row) else { continue };
            row.cells.retain(|(n, _)| *n != name);
            if let Some(value) = value {
                row.cells.push((name, value));
            }
        }
        self.file.arrange();
    }

    fn change_column(&mut self, at: usize, new: Column) {
        let Some(old) = self.file.columns.get(at).cloned() else { return };
        if !data_file::is_name(&new.name) || new.name == "id" || (new.name != old.name && self.file.column(&new.name).is_some()) {
            self.complaint = Some(tf("data.bad_name", &[("name", &new.name)]));
            return;
        }
        self.remember(Some(format!("column {at}")));
        if let Some(width) = self.widths.remove(&old.name) {
            self.widths.insert(new.name.clone(), width);
        }
        self.file.rename_column(&old.name, &new.name);
        if (old.kind, old.list) != (new.kind, new.list) {
            for row in &mut self.file.rows {
                for (_, value) in row.cells.iter_mut().filter(|(name, _)| *name == new.name) {
                    let single =
                        |v: &Value| if let (Value::List(items), true) = (v, old.list) { items.first().cloned() } else { Some(v.clone()) };
                    let turned = match (old.list, new.list) {
                        (false, true) if old.kind == new.kind => Some(Value::List(vec![value.clone()])),
                        (true, false) if old.kind == new.kind => single(value),
                        // What cannot be turned stays, and is marked as wrong: nothing is lost by a wrong click.
                        _ => read_cell(&new, &cell_text(&old, value)).ok().flatten(),
                    };
                    if let Some(turned) = turned {
                        *value = turned;
                    }
                }
            }
        }
        let mut new = new;
        if new.kind == ColumnKind::Choice && new.options.is_empty() {
            // The texts that are in it already.
            for row in &self.file.rows {
                if let Some(Value::Str(s)) = get(&row.cells, &new.name)
                    && !s.is_empty()
                    && !new.options.contains(s)
                {
                    new.options.push(s.clone());
                }
            }
            if new.options.is_empty() {
                new.options.push("one".into());
            }
        }
        // A default of another kind is no default.
        new.default = new.default.take().filter(|v| new.check(v).is_ok());
        self.file.columns[at] = new;
    }

    /// Rows of tabs, as every spreadsheet copies them. New rows are added for what does not fit.
    fn paste(&mut self, copied: &str) {
        let (Some(cursor), Some(anchor)) = (self.cursor, self.anchor) else { return };
        let lines: Vec<Vec<&str>> =
            copied.trim_end_matches(['\n', '\r']).split('\n').map(|l| l.trim_end_matches('\r').split('\t').collect()).collect();
        let shown = self.shown();
        let place = |c: Cell| shown.iter().position(|r| *r == c.row).unwrap_or(0);
        let (top, left) = (place(cursor).min(place(anchor)), cursor.column.min(anchor.column));
        // One value fills everything that is selected.
        let fill = lines.len() == 1 && lines[0].len() == 1;
        let (rows, columns) = if fill {
            (place(cursor).abs_diff(place(anchor)) + 1, cursor.column.abs_diff(anchor.column) + 1)
        } else {
            (lines.len(), lines.iter().map(Vec::len).max().unwrap_or(0))
        };
        self.remember(None);
        let (mut cells, mut bad) = (Vec::new(), Vec::new());
        for i in 0..rows {
            let row = shown.get(top + i).copied().unwrap_or_else(|| {
                let id = free_name("item", |n| self.file.row(n).is_some());
                self.file.rows.push(Row { id, cells: Vec::new() });
                self.file.rows.len() - 1
            });
            for j in 0..columns {
                let Some(text) = (if fill { Some(lines[0][0]) } else { lines[i].get(j).copied() }) else { continue };
                let cell = Cell { row, column: left + j };
                if cell.column == 0 {
                    if !text.trim().is_empty() && !fill {
                        self.file.rename_row(row, text.trim());
                    }
                } else if let Some(column) = self.file.columns.get(cell.column - 1) {
                    match read_cell(column, text) {
                        Ok(value) => cells.push((cell, value)),
                        Err(e) => bad.push(e),
                    }
                }
            }
        }
        self.put(cells);
        self.complaint = bad.first().map(|e| tf("data.not_pasted", &[("n", &bad.len().to_string()), ("why", e)]));
    }

    /// Rows that pass the filter.
    fn shown(&self) -> Vec<usize> {
        let wanted = self.filter.trim().to_lowercase();
        let has = |r: &Row| {
            wanted.is_empty()
                || r.id.to_lowercase().contains(&wanted)
                || r.cells.iter().any(|(_, v)| plain(v).to_lowercase().contains(&wanted))
        };
        self.file.rows.iter().enumerate().filter(|(_, r)| has(r)).map(|(i, _)| i).collect()
    }

    /// Selected rows of the shown ones, and columns.
    fn selection(&self, shown: &[usize]) -> Option<(std::ops::RangeInclusive<usize>, std::ops::RangeInclusive<usize>)> {
        let (a, b) = (self.anchor?, self.cursor?);
        let place = |c: Cell| shown.iter().position(|r| *r == c.row);
        let (x, y) = (place(a)?, place(b)?);
        Some((x.min(y)..=x.max(y), a.column.min(b.column)..=a.column.max(b.column)))
    }

    fn text_of(&self, cell: Cell) -> String {
        let Some(row) = self.file.rows.get(cell.row) else { return String::new() };
        let Some(column) = cell.column.checked_sub(1).and_then(|c| self.file.columns.get(c)) else { return row.id.clone() };
        get(&row.cells, &column.name).map(|v| cell_text(column, v)).unwrap_or_default()
    }

    fn copied(&self, shown: &[usize]) -> Option<String> {
        let (rows, columns) = self.selection(shown)?;
        let line = |row: usize| {
            let cells = columns.clone().map(|column| self.text_of(Cell { row, column }).replace(['\t', '\n'], " "));
            cells.collect::<Vec<_>>().join("\t")
        };
        Some(rows.map(|i| line(shown[i])).collect::<Vec<_>>().join("\n"))
    }

    // ---- the table -----------------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui, text: &str, edits: &mut Vec<Edit>) {
        ui.horizontal_wrapped(|ui| {
            if ui.button(format!("{}  {}", icon::PLUS, t("data.add_row"))).clicked() {
                edits.push(Edit::AddRow(self.cursor.map_or(self.file.rows.len(), |c| c.row + 1)));
            }
            if ui.button(format!("{}  {}", icon::PLUS, t("data.add_column"))).clicked() {
                edits.push(Edit::AddColumn(self.file.columns.len()));
            }
            ui.separator();
            theme::search_field(ui, &mut self.filter, t("data.find"), 180.0);
            ui.separator();
            if ui.button("TOML").on_hover_text(t("asset.open_text")).clicked() {
                self.as_text = true;
            }
            if text.lines().any(|l| l.trim_start().starts_with('#')) {
                ui.colored_label(theme::WARN, icon::WARN).on_hover_text(t("interface.comments"));
            }
            if !self.problems.is_empty() {
                let n = self.problems.len().to_string();
                let link =
                    egui::Button::new(RichText::new(format!("{}  {}", icon::WARN, tf("data.problems", &[("n", &n)]))).color(theme::ERROR));
                if ui.add(link.frame(false)).on_hover_text(t("data.next_problem")).clicked() {
                    // The next one after the cursor, and the first after the last.
                    let mut places: Vec<_> = self.problems.keys().copied().collect();
                    places.sort_unstable();
                    let now = self.cursor.map_or((0, 0), |c| (c.row, c.column + 1));
                    let (row, column) = places.iter().copied().find(|p| *p >= now).unwrap_or(places[0]);
                    self.filter.clear();
                    self.go(Cell { row, column }, false);
                }
            }
            if let Some(e) = &self.complaint {
                ui.colored_label(theme::WARN, e);
            }
        });
    }

    /// Takes what was typed; the reason when it does not fit.
    fn typed(&mut self, edits: &mut Vec<Edit>) {
        let (Some((typed, _)), Some(cell)) = (self.typing.take(), self.cursor) else { return };
        self.complaint = None;
        let Some(column) = cell.column.checked_sub(1).and_then(|c| self.file.columns.get(c)) else {
            if !typed.trim().is_empty() {
                edits.push(Edit::Id(cell.row, typed.trim().to_owned()));
            }
            return;
        };
        if typed == self.text_of(cell) {
            return;
        }
        match read_cell(column, &typed) {
            Ok(value) => edits.push(Edit::Cells(vec![(cell, value)], None)),
            Err(e) => self.complaint = Some(e),
        }
    }

    fn begin_typing(&mut self, start: Option<String>, edits: &mut Vec<Edit>) {
        let Some(cell) = self.cursor else { return };
        let column = cell.column.checked_sub(1).and_then(|c| self.file.columns.get(c));
        let value = column.and_then(|c| get(&self.file.rows.get(cell.row)?.cells, &c.name));
        if let Some(c) = column {
            if c.kind == ColumnKind::Switch && !c.list {
                let on = matches!(value.cloned().unwrap_or_else(|| c.usual()), Value::Bool(true));
                edits.push(Edit::Cells(vec![(cell, Some(Value::Bool(!on)))], None));
                return;
            }
            // A text with a separator in it would come apart.
            if start.is_none()
                && value.is_some_and(|v| c.check(v).is_ok() && read_cell(c, &cell_text(c, v)).ok().flatten().as_ref() != Some(v))
            {
                self.complaint = Some(t("data.in_inspector").into());
                return;
            }
        }
        self.typing = Some((start.unwrap_or_else(|| self.text_of(cell)), true));
    }

    fn keys(&mut self, ui: &egui::Ui, shown: &[usize], edits: &mut Vec<Edit>) {
        if self.typing.is_some() || ui.ctx().text_edit_focused() || !ui.rect_contains_pointer(ui.max_rect()) {
            return;
        }
        let Some(cursor) = self.cursor else { return };
        let Some(at) = shown.iter().position(|r| *r == cursor.row) else { return };
        let selected = self.selection(shown);
        let rows =
            |s: &Option<(std::ops::RangeInclusive<usize>, _)>| s.iter().flat_map(|(r, _)| r.clone()).map(|i| shown[i]).collect::<Vec<_>>();
        let shift = ui.input(|i| i.modifiers.shift);
        let press = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key) || i.consume_key(Modifiers::SHIFT, key));
        let page = ((ui.clip_rect().height() / LINE) as usize).saturating_sub(3).max(1);
        let (mut row, mut column) = (at, cursor.column);
        for (key, x, y) in [
            (Key::ArrowLeft, -1, 0isize),
            (Key::ArrowRight, 1isize, 0),
            (Key::ArrowUp, 0, -1),
            (Key::ArrowDown, 0, 1),
            (Key::PageUp, 0, -(page as isize)),
            (Key::PageDown, 0, page as isize),
            (Key::Home, -(cursor.column as isize), 0),
            (Key::End, self.file.columns.len() as isize, 0),
        ] {
            if press(key) {
                row = row.saturating_add_signed(y).min(shown.len() - 1);
                column = column.saturating_add_signed(x).min(self.file.columns.len());
            }
        }
        if (row, column) != (at, cursor.column) {
            self.go(Cell { row: shown[row], column }, shift);
            return;
        }
        if press(Key::Tab) {
            let column = if shift { column.saturating_sub(1) } else { (column + 1).min(self.file.columns.len()) };
            self.go(Cell { row: cursor.row, column }, false);
            return;
        }
        if press(Key::Delete) || press(Key::Backspace) {
            if let Some((_, columns)) = &selected {
                let cells: Vec<_> = rows(&selected)
                    .iter()
                    .flat_map(|&row| columns.clone().filter(|c| *c > 0).map(move |column| (Cell { row, column }, None)))
                    .collect();
                // The ids alone stand for their rows.
                edits.push(if cells.is_empty() { Edit::RemoveRows(rows(&selected)) } else { Edit::Cells(cells, None) });
            }
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::D)) {
            edits.push(Edit::CopyRows(rows(&selected)));
        }
        if press(Key::Enter) || press(Key::F2) {
            self.begin_typing(None, edits);
            return;
        }
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Copy | egui::Event::Cut => {
                    if let Some(text) = self.copied(shown) {
                        ui.ctx().copy_text(text);
                    }
                    if event == egui::Event::Cut
                        && let Some((_, columns)) = &selected
                    {
                        let cut = rows(&selected)
                            .iter()
                            .flat_map(|&row| columns.clone().filter(|c| *c > 0).map(move |column| (Cell { row, column }, None)))
                            .collect();
                        edits.push(Edit::Cells(cut, None));
                    }
                }
                egui::Event::Paste(text) => edits.push(Edit::Paste(text)),
                egui::Event::Text(text) if !text.trim().is_empty() => {
                    self.begin_typing(Some(text), edits);
                    break;
                }
                egui::Event::Text(_) if self.is_switch(cursor) => self.begin_typing(None, edits),
                _ => {}
            }
        }
    }

    fn is_switch(&self, cell: Cell) -> bool {
        cell.column.checked_sub(1).and_then(|c| self.file.columns.get(c)).is_some_and(|c| c.kind == ColumnKind::Switch && !c.list)
    }

    fn table(&mut self, ui: &mut egui::Ui, edits: &mut Vec<Edit>) {
        let shown = self.shown();
        self.keys(ui, &shown, edits);
        let selected = self.selection(&shown);
        let columns = self.file.columns.clone();
        let mut lefts = vec![0.0, IDS];
        for c in &columns {
            let w = self.widths.get(&c.name).copied().unwrap_or_else(|| width(c));
            lefts.push(lefts[lefts.len() - 1] + w);
        }
        let wide = lefts[lefts.len() - 1];
        let size = vec2(wide + MORE, HEAD + LINE * (shown.len() + 1) as f32);
        egui::ScrollArea::both().id_salt("data-table").auto_shrink([false, false]).show_viewport(ui, |ui, view| {
            let origin = ui.max_rect().min;
            ui.allocate_space(size);
            let clip = ui.clip_rect();
            let cell_rect = |i: usize, column: usize| {
                let x = if column == 0 { clip.left() } else { origin.x + lefts[column] };
                let min = pos2(x, origin.y + HEAD + LINE * i as f32);
                Rect::from_min_size(min, vec2(lefts[column + 1] - lefts[column], LINE))
            };
            if std::mem::take(&mut self.reveal)
                && let Some(cursor) = self.cursor
                && let Some(i) = shown.iter().position(|r| *r == cursor.row)
            {
                // Not under the names and ids, which stay in place.
                let mut r = cell_rect(i, cursor.column);
                r.min.y -= HEAD;
                r.min.x = if cursor.column == 0 { r.min.x } else { r.min.x - IDS };
                ui.scroll_to_rect(r, None);
            }
            let first = ((view.min.y / LINE) as usize).min(shown.len());
            let last = (((view.max.y - HEAD) / LINE).ceil().max(0.0) as usize).min(shown.len());
            let body = Rect::from_min_max(clip.min + vec2(IDS, HEAD), clip.max);
            let side = Rect::from_min_max(clip.min + vec2(0.0, HEAD), pos2(clip.left() + IDS, clip.bottom()));
            for (area, frozen) in [(body, false), (side, true)] {
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("data-cells", frozen)));
                ui.set_clip_rect(area.intersect(clip));
                let range = if frozen { 0..1 } else { 1..columns.len() + 1 };
                for (i, &row) in shown.iter().enumerate().take(last).skip(first) {
                    for column in range.clone() {
                        let rect = cell_rect(i, column);
                        if rect.right() >= area.left() && rect.left() <= area.right() {
                            let on = selected.as_ref().is_some_and(|(r, c)| r.contains(&i) && c.contains(&column));
                            self.cell(&mut ui, rect, Cell { row, column }, on, &shown, edits);
                        }
                    }
                }
                if frozen {
                    let rect = Rect::from_min_size(pos2(clip.left(), origin.y + HEAD + LINE * shown.len() as f32), vec2(IDS, LINE));
                    if ui.put(rect, egui::Button::new(icon::PLUS).frame(false)).on_hover_text(t("data.add_row")).clicked() {
                        edits.push(Edit::AddRow(self.file.rows.len()));
                    }
                }
            }
            // A drag over the cells selects them.
            if self.typing.is_none()
                && ui.input(|i| i.pointer.primary_down() && i.pointer.is_decidedly_dragging())
                && let (Some(from), Some(at)) = (ui.input(|i| i.pointer.press_origin()), ui.input(|i| i.pointer.interact_pos()))
                && Rect::from_min_max(pos2(clip.left(), clip.top() + HEAD), clip.max).contains(from)
                && !shown.is_empty()
                && !egui::DragAndDrop::has_any_payload(ui.ctx())
            {
                let i = (((at.y - origin.y - HEAD) / LINE).max(0.0) as usize).min(shown.len() - 1);
                let x = if at.x < clip.left() + IDS { 0.0 } else { at.x - origin.x };
                let column = lefts.partition_point(|l| *l <= x).saturating_sub(1).min(columns.len());
                self.cursor = Some(Cell { row: shown[i], column });
            }
            self.head(ui, clip, origin, &lefts, &columns, edits);
        });
    }

    fn head(&mut self, ui: &mut egui::Ui, clip: Rect, origin: Pos2, lefts: &[f32], columns: &[Column], edits: &mut Vec<Edit>) {
        let bar = Rect::from_min_size(clip.min, vec2(clip.width(), HEAD));
        let names = Rect::from_min_max(pos2(clip.left() + IDS, clip.top()), bar.max);
        ui.painter_at(bar).rect_filled(bar, 0.0, theme::PANEL);
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(names).id_salt("data-head"));
        inner.set_clip_rect(names);
        for (i, c) in columns.iter().enumerate() {
            let rect = Rect::from_min_max(pos2(origin.x + lefts[i + 1], clip.top()), pos2(origin.x + lefts[i + 2], clip.top() + HEAD));
            if !rect.intersects(names) {
                continue;
            }
            let hit = inner.interact(rect, inner.id().with(("head", &c.name)), Sense::click());
            let paint = inner.painter_at(rect.intersect(names));
            if self.column == Some(i) || hit.hovered() {
                paint.rect_filled(rect, 0.0, if self.column == Some(i) { theme::SELECT } else { theme::SURFACE });
            }
            paint.text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, &c.name, FontId::proportional(13.0), theme::TEXT);
            paint.vline(rect.right() - 0.5, rect.y_range(), (1.0, theme::BORDER));
            if hit.clicked() {
                (self.column, self.cursor, self.anchor, self.typing) = (Some(i), None, None, None);
            }
            let note = if c.note.is_empty() { kind_name(c.kind).to_owned() } else { format!("{}\n{}", kind_name(c.kind), c.note) };
            hit.on_hover_text(note).context_menu(|ui| column_menu(ui, i, edits));
            let edge = Rect::from_center_size(pos2(rect.right(), rect.center().y), vec2(8.0, HEAD));
            let edge = inner.interact(edge, inner.id().with(("edge", &c.name)), Sense::click_and_drag());
            if edge.hovered() || edge.dragged() {
                inner.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if edge.dragged() {
                self.widths.insert(c.name.clone(), (rect.width() + edge.drag_delta().x).clamp(40.0, 800.0));
            }
            if edge.double_clicked() {
                self.widths.remove(&c.name);
            }
        }
        let more = Rect::from_min_size(pos2(origin.x + lefts[lefts.len() - 1], clip.top()), vec2(MORE, HEAD));
        if inner.put(more, egui::Button::new(icon::PLUS).frame(false)).on_hover_text(t("data.add_column")).clicked() {
            edits.push(Edit::AddColumn(columns.len()));
        }
        let corner = Rect::from_min_size(clip.min, vec2(IDS, HEAD));
        ui.interact(corner, ui.id().with("ids"), Sense::click()).on_hover_text(t("data.id_hint")).context_menu(|ui| {
            for (name, down) in [("data.sort_up", false), ("data.sort_down", true)] {
                if ui.button(t(name)).clicked() {
                    edits.push(Edit::Sort(0, down));
                    ui.close();
                }
            }
        });
        let paint = ui.painter_at(bar);
        paint.text(corner.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, "id", FontId::proportional(13.0), theme::TEXT_DIM);
        paint.hline(bar.x_range(), bar.bottom() - 0.5, (1.0, theme::BORDER));
        ui.painter_at(clip).vline(corner.right() - 0.5, clip.y_range(), (1.0, theme::BORDER));
    }

    fn cell(&mut self, ui: &mut egui::Ui, rect: Rect, cell: Cell, on: bool, shown: &[usize], edits: &mut Vec<Edit>) {
        let column = cell.column.checked_sub(1).map(|c| self.file.columns[c].clone());
        let here = self.cursor == Some(cell);
        let paint = ui.painter_at(rect);
        let hit = ui.interact(rect, ui.id().with(("cell", cell.row, cell.column)), Sense::click_and_drag());
        let wrong = self.problems.get(&(cell.row, cell.column)).cloned();
        let fill = match (on, wrong.is_some()) {
            (true, _) => theme::SELECT,
            (_, true) => theme::ERROR.gamma_multiply(0.18),
            _ if cell.column == 0 => theme::PANEL,
            _ => theme::INPUT_BG,
        };
        paint.rect_filled(rect, 0.0, fill);
        paint.rect_stroke(rect, 0.0, (0.5, theme::BORDER), StrokeKind::Inside);
        let row = &self.file.rows[cell.row];
        match &column {
            None => {
                let ink = if row.id.is_empty() { theme::ERROR } else { theme::TEXT };
                paint.text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, &row.id, FontId::proportional(13.0), ink);
            }
            Some(c) => {
                let own = get(&row.cells, &c.name).cloned();
                let set = own.is_some();
                draw_value(&paint, rect, c, &own.unwrap_or_else(|| c.usual()), set);
            }
        }
        if here {
            paint.rect_stroke(rect, 0.0, (1.5, theme::ACCENT), StrokeKind::Inside);
        }
        if hit.drag_started() || hit.clicked() {
            // Elsewhere: what was being typed is finished.
            self.typed(edits);
            let extend = ui.input(|i| i.modifiers.shift);
            let boxed = self.is_switch(cell) && hit.interact_pointer_pos().is_some_and(|p| (p.x - rect.center().x).abs() < 9.0);
            self.go(cell, extend);
            self.reveal = false;
            if boxed && hit.clicked() && !extend {
                self.begin_typing(None, edits);
            }
        }
        if hit.double_clicked() && !self.is_switch(cell) {
            self.begin_typing(None, edits);
        }
        if hit.secondary_clicked() && !on {
            self.go(cell, false);
            self.reveal = false;
        }
        if let Some(c) = &column
            && c.kind == ColumnKind::File
            && let Some(file) = hit.dnd_release_payload::<crate::scene::AssetDrag>()
            && let Ok(path) = file.0.strip_prefix(&self.root)
        {
            let path = Value::Str(path.to_string_lossy().replace('\\', "/"));
            let value = if c.list {
                let mut items =
                    if let Some(Value::List(l)) = get(&row_cells(&self.file, cell.row), &c.name) { l.clone() } else { Vec::new() };
                items.push(path);
                Value::List(items)
            } else {
                path
            };
            edits.push(Edit::Cells(vec![(cell, Some(value))], None));
        }
        let hit = if let Some(e) = wrong { hit.on_hover_text(e) } else { hit };
        hit.context_menu(|ui| self.row_menu(ui, cell, shown, edits));
        if here && self.typing.is_some() {
            self.typing_field(ui, rect, column.as_ref(), shown, edits);
        }
    }

    fn row_menu(&self, ui: &mut egui::Ui, cell: Cell, shown: &[usize], edits: &mut Vec<Edit>) {
        let rows: Vec<usize> = self.selection(shown).map(|(r, _)| r.map(|i| shown[i]).collect()).unwrap_or_else(|| vec![cell.row]);
        let mut action = |ui: &mut egui::Ui, glyph, name: &'static str, edit: Edit| {
            if theme::menu_action(ui, glyph, t(name), "", true).clicked() {
                edits.push(edit);
                ui.close();
            }
        };
        action(ui, icon::PLUS, "data.insert_row", Edit::AddRow(cell.row + 1));
        action(ui, icon::COPY, "interface.duplicate", Edit::CopyRows(rows.clone()));
        action(ui, icon::CARET_UP, "data.up", Edit::MoveRow(cell.row, -1));
        action(ui, icon::CARET_DOWN, "data.down", Edit::MoveRow(cell.row, 1));
        action(ui, icon::TRASH, "interface.remove", Edit::RemoveRows(rows));
    }

    /// The field over the cell, with what it may be below it.
    fn typing_field(&mut self, ui: &mut egui::Ui, rect: Rect, column: Option<&Column>, shown: &[usize], edits: &mut Vec<Edit>) {
        let Some(cell) = self.cursor else { return };
        let choices = match column {
            Some(c) if c.kind == ColumnKind::Choice && !c.list => c.options.clone(),
            Some(c) if c.kind == ColumnKind::Row && !c.list => self.ids(&c.of).unwrap_or_default(),
            _ => Vec::new(),
        };
        let Some((typed, fresh)) = &mut self.typing else { return };
        let begins = *fresh;
        let field = egui::TextEdit::singleline(typed).id(ui.id().with("typing")).margin(vec2(7.0, 4.0)).desired_width(rect.width());
        let output = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| field.min_size(rect.size()).show(ui)).inner;
        if std::mem::take(fresh) {
            output.response.request_focus();
            // The cursor goes behind what is there.
            let mut state = output.state;
            let end = egui::text::CCursor::new(typed.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), output.response.id);
        }
        let wanted = typed.to_lowercase();
        let now = column.map(|_| String::new());
        let fits: Vec<String> = choices
            .iter()
            .filter(|c| begins || c.to_lowercase().contains(&wanted) || now.as_deref() == Some(typed))
            .take(200)
            .cloned()
            .collect();
        let (enter, tab, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Tab), i.key_pressed(Key::Escape)));
        let mut done = output.response.lost_focus() && !begins;
        if !fits.is_empty() {
            let area = egui::Area::new(ui.id().with("choices")).order(egui::Order::Foreground).fixed_pos(rect.left_bottom());
            let inside = area.show(ui.ctx(), |ui| {
                theme::overlay_frame().show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.set_min_width(rect.width());
                        fits.iter().find(|name| ui.selectable_label(false, name.as_str()).clicked()).cloned()
                    })
                })
            });
            if let Some(name) = inside.inner.inner.inner {
                *typed = name;
                done = true;
            } else if inside.response.contains_pointer()
                || ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| inside.response.rect.contains(p))
            {
                // The press on the list took the focus away.
                done &= enter || tab || escape;
            }
            if enter && !choices.contains(typed) && !typed.is_empty() {
                typed.clone_from(&fits[0]);
            }
        }
        if escape {
            self.typing = None;
        } else if done {
            self.typed(edits);
            // On to the next cell, as in every spreadsheet.
            let at = shown.iter().position(|r| *r == cell.row).unwrap_or(0);
            if tab {
                self.go(Cell { column: (cell.column + 1).min(self.file.columns.len()), ..cell }, false);
            } else if enter && at + 1 < shown.len() {
                self.go(Cell { row: shown[at + 1], ..cell }, false);
            }
        }
    }

    // ---- the inspector -------------------------------------------------------------------------

    fn column_form(&mut self, ui: &mut egui::Ui, at: usize, edits: &mut Vec<Edit>) {
        let old = self.file.columns[at].clone();
        let mut c = old.clone();
        theme::panel_header(ui, icon::TABLE, t("data.column"), &old.name, theme::INFO);
        theme::form_row(ui, t("data.name"), |ui| {
            // A name in the making is no name.
            let id = ui.id().with("name");
            let mut draft = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| c.name.clone());
            let field = ui.add(egui::TextEdit::singleline(&mut draft).desired_width(ui.available_width() - 10.0));
            if field.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, draft));
            } else {
                ui.data_mut(|d| d.remove::<String>(id));
                if field.lost_focus() {
                    draft.trim().clone_into(&mut c.name);
                }
            }
        });
        theme::form_row(ui, t("data.kind"), |ui| {
            egui::ComboBox::from_id_salt("data-kind").selected_text(kind_name(c.kind)).show_ui(ui, |ui| {
                for variant in ColumnKind::info().variants {
                    if let Ok(kind) = ColumnKind::from_value(&Value::Str(variant.name.into())) {
                        ui.selectable_value(&mut c.kind, kind, kind_name(kind));
                    }
                }
            });
        });
        theme::form_row(ui, t("data.list"), |ui| {
            theme::switch(ui, &mut c.list, false, "", t("data.list"));
        });
        theme::form_row(ui, t("data.note"), |ui| {
            if let Some(note) = text(ui, &c.note) {
                c.note = note;
            }
        });
        match c.kind {
            ColumnKind::Number | ColumnKind::Integer => {
                for (name, side) in [("data.min", &mut c.min), ("data.max", &mut c.max)] {
                    theme::form_row(ui, t(name), |ui| {
                        let mut on = side.is_some();
                        if theme::switch(ui, &mut on, false, "", t(name)).changed() {
                            *side = on.then_some(if name == "data.max" { 100.0 } else { 0.0 });
                        }
                        if let Some(v) = side {
                            ui.add(egui::DragValue::new(v).speed(0.1));
                        }
                    });
                }
            }
            ColumnKind::Choice => {
                let list = Column { name: "options".into(), list: true, ..Default::default() };
                let now = Value::List(c.options.iter().cloned().map(Value::Str).collect());
                ui.label(RichText::new(t("data.options")).color(theme::TEXT_DIM));
                if let Some((Value::List(items), _)) = self.control(ui, &list, &now) {
                    c.options = items.iter().map(plain).collect();
                }
            }
            ColumnKind::Row => theme::form_row(ui, t("data.of"), |ui| {
                let file = Column { kind: ColumnKind::File, ..Default::default() };
                if let Some((of, _)) = self.control(ui, &file, &Value::Str(c.of.clone())) {
                    c.of = plain(&of);
                }
                ui.label(RichText::new(t("data.of_hint")).color(theme::TEXT_DIM));
            }),
            _ => {}
        }
        theme::form_row(ui, t("data.default"), |ui| {
            let mut on = c.default.is_some();
            if theme::switch(ui, &mut on, false, "", t("data.default")).changed() {
                c.default = on.then(|| c.usual());
            }
            if let Some(now) = c.default.clone() {
                ui.vertical(|ui| {
                    if let Some((value, _)) = self.control(ui, &old, &now) {
                        c.default = Some(value);
                    }
                });
            }
        });
        if c != old {
            edits.push(Edit::Column(at, Box::new(c)));
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for (name, edit) in [
                ("data.sort_up", Edit::Sort(at + 1, false)),
                ("data.sort_down", Edit::Sort(at + 1, true)),
                ("data.left", Edit::MoveColumn(at, -1)),
                ("data.right", Edit::MoveColumn(at, 1)),
                ("interface.remove", Edit::RemoveColumn(at)),
            ] {
                if ui.button(t(name)).clicked() {
                    edits.push(edit);
                }
            }
        });
    }

    fn row_form(&mut self, ui: &mut egui::Ui, cursor: Cell, edits: &mut Vec<Edit>) {
        let row = self.file.rows[cursor.row].clone();
        theme::panel_header(ui, icon::TABLE, t("data.row"), &row.id, theme::INFO);
        theme::form_row(ui, "id", |ui| {
            let id = ui.id().with(("id", cursor.row));
            let mut draft = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| row.id.clone());
            let field = ui.add(egui::TextEdit::singleline(&mut draft).desired_width(ui.available_width() - 10.0));
            if field.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, draft));
            } else {
                ui.data_mut(|d| d.remove::<String>(id));
                if field.lost_focus() && !draft.trim().is_empty() {
                    edits.push(Edit::Id(cursor.row, draft.trim().to_owned()));
                }
            }
        });
        for (i, column) in self.file.columns.clone().iter().enumerate() {
            let cell = Cell { row: cursor.row, column: i + 1 };
            let own = get(&row.cells, &column.name);
            let name = if own.is_some() { column.name.clone() } else { format!("{}  ·", column.name) };
            ui.push_id((cursor.row, &column.name), |ui| {
                theme::form_row(ui, &name, |ui| {
                    if !column.note.is_empty() {
                        ui.label(RichText::new(icon::INFO).color(theme::TEXT_DIM)).on_hover_text(&column.note);
                    }
                    if own.is_some() && theme::icon_button_sized(ui, icon::ERASER, false, t("interface.clear"), 20.0).clicked() {
                        edits.push(Edit::Cells(vec![(cell, None)], None));
                    }
                    ui.vertical(|ui| {
                        if let Some((value, _)) = self.control(ui, column, &own.cloned().unwrap_or_else(|| column.usual())) {
                            edits.push(Edit::Cells(vec![(cell, Some(value))], Some(format!("{cell:?}"))));
                        }
                    });
                });
                if let Some(e) = self.problems.get(&(cell.row, cell.column)) {
                    ui.colored_label(theme::ERROR, e);
                }
            });
        }
    }

    /// Edits a value of a column; the new one, and whether the hand still holds it.
    fn control(&mut self, ui: &mut egui::Ui, column: &Column, now: &Value) -> Option<(Value, bool)> {
        if !column.list {
            return self.control_one(ui, column, now);
        }
        let mut items = if let Value::List(items) = now { items.clone() } else { Vec::new() };
        let one = Column { list: false, default: None, ..column.clone() };
        let (mut out, mut gone) = (None, None);
        for (i, item) in items.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    if theme::icon_button_sized(ui, icon::CLOSE, false, t("interface.remove"), 20.0).clicked() {
                        gone = Some(i);
                    }
                    ui.vertical(|ui| {
                        if let Some((value, held)) = self.control_one(ui, &one, item) {
                            *item = value;
                            out = Some(held);
                        }
                    });
                });
            });
        }
        if let Some(i) = gone {
            items.remove(i);
            out = Some(false);
        }
        if theme::icon_button_sized(ui, icon::PLUS, false, t("data.add_item"), 20.0).clicked() {
            items.push(one.usual());
            out = Some(false);
        }
        out.map(|held| (Value::List(items), held))
    }

    fn control_one(&mut self, ui: &mut egui::Ui, column: &Column, now: &Value) -> Option<(Value, bool)> {
        match column.kind {
            ColumnKind::Text => text(ui, &plain(now)).map(|s| (Value::Str(s), false)),
            ColumnKind::File => {
                let mut out = text(ui, &plain(now)).map(Value::Str);
                if let Some(file) = ui.response().dnd_release_payload::<crate::scene::AssetDrag>()
                    && let Ok(path) = file.0.strip_prefix(&self.root)
                {
                    out = Some(Value::Str(path.to_string_lossy().replace('\\', "/")));
                }
                out.map(|v| (v, false))
            }
            ColumnKind::Number | ColumnKind::Integer => {
                let mut v = match now {
                    Value::Int(i) => *i as f64,
                    Value::Float(f) => *f,
                    _ => 0.0,
                };
                let whole = column.kind == ColumnKind::Integer;
                let speed = if whole { 0.1 } else { (v.abs() * 0.01).clamp(0.001, 10.0) };
                let field = egui::DragValue::new(&mut v)
                    .range(column.min.unwrap_or(f64::MIN)..=column.max.unwrap_or(f64::MAX))
                    .clamp_existing_to_range(false)
                    .max_decimals(if whole { 0 } else { 6 })
                    .speed(speed);
                let field = ui.add(field);
                let v = if whole { v.round() } else { v };
                let value = if v.fract() == 0.0 && v.abs() < 1e15 { Value::Int(v as i64) } else { Value::Float(v) };
                field.changed().then_some((value, field.dragged()))
            }
            ColumnKind::Switch => {
                let mut on = *now == Value::Bool(true);
                theme::switch(ui, &mut on, false, "", &column.name).changed().then_some((Value::Bool(on), false))
            }
            ColumnKind::Choice => choice(ui, &column.name, &plain(now), column.options.iter().map(String::as_str)).map(|v| (v, false)),
            ColumnKind::Row => {
                let ids = self.ids(&column.of).unwrap_or_default();
                let names = std::iter::once("").chain(ids.iter().map(String::as_str));
                choice(ui, &column.name, &plain(now), names).map(|v| (v, false))
            }
            ColumnKind::Color => {
                let mut c = color(now).unwrap_or([255; 4]);
                ui.color_edit_button_srgba_unmultiplied(&mut c).changed().then(|| (Value::Str(hex(c)), true))
            }
            ColumnKind::Vector => {
                let Value::List(items) = now else { return None };
                let mut v: Vec<f32> = items.iter().filter_map(number).collect();
                let mut held = None;
                ui.horizontal(|ui| {
                    for x in &mut v {
                        let field = ui.add(egui::DragValue::new(x).speed(0.05).max_decimals(4));
                        if field.changed() {
                            held = Some(field.dragged());
                        }
                    }
                });
                held.map(|held| (Value::List(v.into_iter().map(float).collect()), held))
            }
            ColumnKind::Curve => {
                let mut points = points_of(now);
                let touch = curve_view(ui, &mut points, Range::Free, Ease::Smooth, true);
                let mut changed = touch.changed && !points.is_empty();
                egui::Grid::new("points").num_columns(3).show(ui, |ui| {
                    let mut gone = None;
                    let many = points.len() > 1;
                    for (i, p) in points.iter_mut().enumerate() {
                        for x in p.iter_mut() {
                            changed |= ui.add(egui::DragValue::new(x).speed(0.05).max_decimals(4).update_while_editing(false)).changed();
                        }
                        if many && theme::icon_button_sized(ui, icon::CLOSE, false, t("interface.remove"), 18.0).clicked() {
                            gone = Some(i);
                        }
                        ui.end_row();
                    }
                    if let Some(i) = gone {
                        points.remove(i);
                        changed = true;
                    }
                });
                if !changed {
                    return None;
                }
                points.sort_by(|a, b| a[0].total_cmp(&b[0]));
                Some((Value::List(points.iter().map(|p| Value::List(vec![float(p[0]), float(p[1])])).collect()), touch.dragged))
            }
            ColumnKind::Gradient => {
                let mut stops = stops(now);
                let touch = gradient_view(ui, &mut stops, true);
                let list = || stops.iter().map(|s| Value::List(vec![float(s.at), Value::Str(hex(s.color.to_rgba8()))])).collect();
                touch.changed.then(|| (Value::List(list()), touch.dragged))
            }
        }
    }

    fn row_list(&mut self, ui: &mut egui::Ui) {
        theme::search_field(ui, &mut self.filter, t("data.find"), ui.available_width());
        let shown = self.shown();
        let now = self.cursor.map(|c| c.row);
        let mut chosen = None;
        egui::ScrollArea::vertical().id_salt("data-rows").auto_shrink([false, false]).show_rows(ui, 22.0, shown.len(), |ui, range| {
            for &row in &shown[range] {
                let wrong = self.problems.keys().any(|(r, _)| *r == row);
                let name = RichText::new(&self.file.rows[row].id);
                let name = if wrong { name.color(theme::ERROR) } else { name };
                let line = egui::Button::selectable(now == Some(row), name).min_size(vec2(ui.available_width(), 20.0));
                if ui.add(line).clicked() {
                    chosen = Some(row);
                }
            }
        });
        if let Some(row) = chosen {
            let column = self.cursor.map_or(0, |c| c.column);
            self.go(Cell { row, column }, false);
        }
    }

    fn finish(&mut self, ui: &egui::Ui, edits: Vec<Edit>, text: &mut String) {
        for edit in edits {
            self.apply(edit, text);
            ui.ctx().request_repaint();
        }
        if ui.input(|i| i.pointer.any_released()) || ui.ctx().memory(|m| m.focused().is_none()) && !ui.input(|i| i.pointer.any_down()) {
            self.gesture = None;
        }
    }
}

fn row_cells(file: &DataFile, row: usize) -> engine::ui_file::Fields {
    file.rows.get(row).map(|r| r.cells.clone()).unwrap_or_default()
}

fn column_menu(ui: &mut egui::Ui, at: usize, edits: &mut Vec<Edit>) {
    for (glyph, name, edit) in [
        (icon::CARET_UP, "data.sort_up", Edit::Sort(at + 1, false)),
        (icon::CARET_DOWN, "data.sort_down", Edit::Sort(at + 1, true)),
        (icon::PLUS, "data.insert_column", Edit::AddColumn(at + 1)),
        (icon::TRASH, "interface.remove", Edit::RemoveColumn(at)),
    ] {
        if theme::menu_action(ui, glyph, t(name), "", true).clicked() {
            edits.push(edit);
            ui.close();
        }
    }
}

fn hex([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }
}

fn points_of(v: &Value) -> Vec<[f32; 2]> {
    let Value::List(items) = v else { return Vec::new() };
    let point = |v: &Value| match v {
        Value::List(p) if p.len() == 2 => Some([number(&p[0])?, number(&p[1])?]),
        _ => None,
    };
    items.iter().filter_map(point).collect()
}

fn stops(v: &Value) -> Vec<ColorStop> {
    let Value::List(items) = v else { return vec![ColorStop::default()] };
    let stop = |v: &Value| match v {
        Value::List(p) if p.len() == 2 => Some(ColorStop { at: number(&p[0])?, color: Color::parse(&plain(&p[1]))? }),
        _ => None,
    };
    let stops: Vec<_> = items.iter().filter_map(stop).collect();
    if stops.is_empty() { vec![ColorStop::default()] } else { stops }
}

/// A value in a cell; one that is only the default is pale.
fn draw_value(paint: &egui::Painter, rect: Rect, column: &Column, v: &Value, set: bool) {
    let ink = if set { theme::TEXT } else { theme::TEXT_FAINT };
    let area = rect.shrink2(vec2(8.0, 4.0));
    let line = |text: &str, x: f32| {
        paint.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(13.0), ink);
    };
    let ink_of = |c: [u8; 4]| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], if set { c[3] } else { c[3] / 2 });
    match (column.kind, v) {
        _ if column.list => line(&cell_text(column, v), area.left()),
        (ColumnKind::Switch, v) => {
            let mark = Rect::from_center_size(rect.center(), Vec2::splat(14.0));
            paint.rect_stroke(mark, 3.0, (1.0, theme::CHECKBOX_BORDER), StrokeKind::Inside);
            if *v == Value::Bool(true) {
                paint.rect_filled(mark.shrink(3.0), 1.5, if set { theme::ACCENT } else { theme::TEXT_FAINT });
            }
        }
        (ColumnKind::Color, v) => {
            let swatch = Rect::from_min_size(area.min + vec2(0.0, 2.0), Vec2::splat(14.0));
            if let Some(c) = color(v) {
                paint.rect_filled(swatch, 3.0, ink_of(c));
            }
            line(&plain(v), swatch.right() + 6.0);
        }
        (ColumnKind::Number | ColumnKind::Integer, v) => {
            paint.text(area.right_center(), Align2::RIGHT_CENTER, plain(v), FontId::proportional(13.0), ink);
        }
        (ColumnKind::Curve, v) => {
            let points = points_of(v);
            let curve = engine::Curve::from_points(&points, Ease::Smooth);
            let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
            let values: Vec<f32> = (0..=40).map(|i| curve.at(first[0] + (last[0] - first[0]) * i as f32 / 40.0)).collect();
            let (low, high) = values.iter().fold((0f32, 0f32), |(l, h), v| (l.min(*v), h.max(*v)));
            let to = |(i, v): (usize, &f32)| {
                pos2(area.left() + area.width() * i as f32 / 40.0, area.bottom() - (v - low) / (high - low).max(1e-6) * area.height())
            };
            paint.add(egui::Shape::line(values.iter().enumerate().map(to).collect(), (1.5, if set { theme::ACCENT } else { ink })));
        }
        (ColumnKind::Gradient, v) => {
            let stops = stops(v);
            let n = 32;
            for i in 0..n {
                let c = engine::gradient(&stops, i as f32 / (n - 1) as f32).unwrap_or(Color::WHITE);
                let x = |i: usize| area.left() + area.width() * i as f32 / n as f32;
                paint.rect_filled(
                    Rect::from_min_max(pos2(x(i), area.top()), pos2(x(i + 1) + 0.5, area.bottom())),
                    0.0,
                    ink_of(c.to_rgba8()),
                );
            }
        }
        _ => line(&cell_text(column, v), area.left()),
    }
}

impl FileView for DataEditor {
    fn as_text(&self) -> bool {
        self.as_text
    }

    fn set_as_text(&mut self, on: bool) {
        self.as_text = on;
    }

    fn badge(&self) -> (&'static str, &'static str) {
        (icon::TABLE, t("data.status"))
    }

    /// `row`, `row.column`, or `.column` for the settings of a column.
    fn select(&mut self, id: &str, text: &str) {
        self.sync(text);
        let (row, column) = id.split_once('.').unwrap_or((id, ""));
        let column = self.file.columns.iter().position(|c| c.name == column);
        if let Some(row) = self.file.rows.iter().position(|r| r.id == row) {
            self.go(Cell { row, column: column.map_or(0, |c| c + 1) }, false);
        } else {
            self.column = column;
        }
    }

    fn history(&mut self, redo: bool, text: &mut String) {
        self.sync(text);
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(file) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.file, file));
        self.gesture = None;
        self.typing = None;
        self.write(text);
    }

    fn files_changed(&mut self) {
        self.others.clear();
        self.look();
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, text: &mut String) -> bool {
        if self.root != root {
            self.root = root.to_owned();
            self.others.clear();
            self.look();
        }
        self.sync(text);
        if self.as_text || self.error.is_some() {
            ui.horizontal_wrapped(|ui| match &self.error {
                Some(e) => {
                    ui.colored_label(theme::ERROR, e);
                }
                None if ui.button(format!("{}  {}", icon::TABLE, t("data.show"))).clicked() => self.as_text = false,
                None => {}
            });
            return !(self.as_text || self.error.is_some());
        }
        let mut edits = Vec::new();
        self.toolbar(ui, text, &mut edits);
        self.table(ui, &mut edits);
        self.finish(ui, edits, text);
        !self.as_text
    }

    fn panel(&mut self, ui: &mut egui::Ui, inspector: bool, text: &mut String) {
        self.sync(text);
        if let Some(e) = &self.error {
            ui.colored_label(theme::ERROR, e);
            return;
        }
        if !inspector {
            self.row_list(ui);
            return;
        }
        let mut edits = Vec::new();
        egui::ScrollArea::vertical().id_salt("data-inspector").auto_shrink([false, false]).show(ui, |ui| {
            match (self.column, self.cursor) {
                (Some(column), _) => self.column_form(ui, column, &mut edits),
                (None, Some(cursor)) => self.row_form(ui, cursor, &mut edits),
                _ => theme::empty_state(ui, icon::TABLE, t("data.nothing")),
            }
        });
        self.finish(ui, edits, text);
    }
}
