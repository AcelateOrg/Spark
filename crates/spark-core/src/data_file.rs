//! Data files (`*.data.toml`): the weapons, items, enemies or levels of a game as a table with typed columns. The
//! editor shows one as a table, a script reads it with `data.load`.
//!
//! ```toml
//! [[columns]]
//! name = "damage"
//! kind = "number"
//! min = 0
//! default = 10
//!
//! [[rows]]
//! id = "sword"
//! damage = 12
//! ```

use spark_reflect::{EnumInfo, ReflectEnum, Value};

use crate::ui_file::{Fields, get, inline, key, number, quoted};

/// The end of the name of every data file.
pub const EXTENSION: &str = ".data.toml";
pub const MAX_COLUMNS: usize = 256;
pub const MAX_ROWS: usize = 65_536;

pub fn is_data_file(path: &std::path::Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(EXTENSION))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum ColumnKind {
    #[default]
    #[reflect(name = "text")]
    Text,
    #[reflect(name = "number")]
    Number,
    #[reflect(name = "integer")]
    Integer,
    #[reflect(name = "switch")]
    Switch,
    /// One of `options`.
    #[reflect(name = "choice")]
    Choice,
    #[reflect(name = "color")]
    Color,
    #[reflect(name = "vector")]
    Vector,
    #[reflect(name = "curve")]
    Curve,
    #[reflect(name = "gradient")]
    Gradient,
    /// The path of a file of the game.
    #[reflect(name = "file")]
    File,
    /// A row of this or another data file.
    #[reflect(name = "row")]
    Row,
}

impl ColumnKind {
    pub fn info() -> &'static EnumInfo {
        Self::enum_info()
    }

    pub fn name(self) -> &'static str {
        self.variant_name()
    }

    /// What a cell without a value and without a default holds.
    pub fn blank(self) -> Value {
        match self {
            Self::Text | Self::Choice | Self::File | Self::Row => Value::Str(String::new()),
            Self::Number | Self::Integer => Value::Int(0),
            Self::Switch => Value::Bool(false),
            Self::Color => Value::Str("#ffffff".into()),
            Self::Vector => Value::List(vec![Value::Int(0), Value::Int(0), Value::Int(0)]),
            Self::Curve => {
                let point = |t: i64, v: i64| Value::List(vec![Value::Int(t), Value::Int(v)]);
                Value::List(vec![point(0, 0), point(1, 1)])
            }
            Self::Gradient => {
                let stop = |at: i64, color: &str| Value::List(vec![Value::Int(at), Value::Str(color.into())]);
                Value::List(vec![stop(0, "#000000"), stop(1, "#ffffff")])
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: ColumnKind,
    /// Every cell holds a list of such values.
    pub list: bool,
    /// What it means, for the people who fill the table.
    pub note: String,
    pub default: Option<Value>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub options: Vec<String>,
    /// For a row: the data file it is in, or empty for this one.
    pub of: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub id: String,
    /// Cells that say something, by the name of their column.
    pub cells: Fields,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataFile {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
}

/// A cell that does not hold what its column asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub row: usize,
    /// Empty for the id.
    pub column: String,
    pub message: String,
}

/// A name a script can write after a dot.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn text(value: Value, what: &str) -> Result<String, String> {
    match value {
        Value::Str(s) => Ok(s),
        _ => Err(format!("{what}: expected a string")),
    }
}

fn exact(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) if f.is_finite() => Some(*f),
        _ => None,
    }
}

fn column(value: Value, nr: usize) -> Result<Column, String> {
    let Value::Map(fields) = value else { return Err(format!("column {nr}: expected [[columns]]")) };
    let name = match get(&fields, "name") {
        Some(Value::Str(name)) => name.clone(),
        _ => return Err(format!("column {nr}: no name")),
    };
    if !is_name(&name) || name == "id" {
        return Err(format!("column {nr}: '{name}' cannot be a name: letters, digits and _, not starting with a digit, and not id"));
    }
    let mut out = Column { name, ..Default::default() };
    let what = format!("column {}", out.name);
    for (key, value) in fields {
        let what = format!("{what}: {key}");
        match key.as_str() {
            "name" => {}
            "kind" => out.kind = ColumnKind::from_value(&value).map_err(|e| format!("{what}: {e}"))?,
            "list" => match value {
                Value::Bool(on) => out.list = on,
                _ => return Err(format!("{what}: expected true or false")),
            },
            "note" => out.note = text(value, &what)?,
            "of" => out.of = text(value, &what)?,
            "default" => out.default = Some(value),
            "min" => out.min = Some(exact(&value).ok_or_else(|| format!("{what}: expected a number"))?),
            "max" => out.max = Some(exact(&value).ok_or_else(|| format!("{what}: expected a number"))?),
            "options" => {
                let Value::List(items) = value else { return Err(format!("{what}: expected a list of strings")) };
                out.options = items.into_iter().map(|v| text(v, &what)).collect::<Result<_, _>>()?;
            }
            k => return Err(format!("{what}: unknown field '{k}' (allowed: name, kind, list, note, default, min, max, options, of)")),
        }
    }
    if out.kind == ColumnKind::Choice && out.options.is_empty() {
        return Err(format!("{what}: a choice needs options"));
    }
    if let Some(default) = &out.default {
        out.check(default).map_err(|e| format!("{what}: default: {e}"))?;
    }
    Ok(out)
}

impl Column {
    /// Whether a value fits, and what is wrong with it.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        if self.list {
            let Value::List(items) = value else { return Err("expected a list".into()) };
            return items.iter().enumerate().try_for_each(|(i, item)| self.check_one(item).map_err(|e| format!("item {}: {e}", i + 1)));
        }
        self.check_one(value)
    }

    fn check_one(&self, value: &Value) -> Result<(), String> {
        let points = |fits: &dyn Fn(&[Value]) -> bool| match value {
            Value::List(points) if !points.is_empty() => points.iter().all(|p| matches!(p, Value::List(p) if fits(p))),
            _ => false,
        };
        let color = |v: &Value| matches!(v, Value::Str(s) if crate::Color::parse(s).is_some());
        match self.kind {
            ColumnKind::Number | ColumnKind::Integer => {
                let n = exact(value).ok_or("expected a number")?;
                if self.kind == ColumnKind::Integer && n.fract() != 0.0 {
                    return Err(format!("expected a whole number, got {n}"));
                }
                match (self.min, self.max) {
                    (Some(min), _) if n < min => Err(format!("{n} is less than {min}")),
                    (_, Some(max)) if n > max => Err(format!("{n} is more than {max}")),
                    _ => Ok(()),
                }
            }
            ColumnKind::Switch => matches!(value, Value::Bool(_)).then_some(()).ok_or_else(|| "expected true or false".into()),
            ColumnKind::Text | ColumnKind::File | ColumnKind::Row => {
                matches!(value, Value::Str(_)).then_some(()).ok_or_else(|| "expected a string".into())
            }
            ColumnKind::Choice => match value {
                Value::Str(s) if s.is_empty() || self.options.contains(s) => Ok(()),
                Value::Str(s) => Err(format!("'{s}' is not one of {}", self.options.join(", "))),
                _ => Err(format!("expected one of {}", self.options.join(", "))),
            },
            ColumnKind::Color => color(value).then_some(()).ok_or_else(|| "expected a color like \"#ff8800\"".into()),
            ColumnKind::Vector => match value {
                Value::List(v) if (2..=3).contains(&v.len()) && v.iter().all(|n| number(n).is_some()) => Ok(()),
                _ => Err("expected [x, y] or [x, y, z]".into()),
            },
            ColumnKind::Curve => points(&|p| p.len() == 2 && p.iter().all(|n| number(n).is_some()))
                .then_some(())
                .ok_or_else(|| "expected [[time, value], ...]".into()),
            ColumnKind::Gradient => points(&|p| matches!(p, [at, c] if number(at).is_some_and(|at| (0.0..=1.0).contains(&at)) && color(c)))
                .then_some(())
                .ok_or_else(|| "expected [[0, \"#000000\"], [1, \"#ffffff\"]]".into()),
        }
    }

    /// What a cell holds that says nothing.
    pub fn usual(&self) -> Value {
        match &self.default {
            Some(v) => v.clone(),
            None if self.list => Value::List(Vec::new()),
            None => match (self.kind, exact(&self.kind.blank())) {
                // Zero is not always allowed.
                (_, Some(zero)) => {
                    let v = zero.max(self.min.unwrap_or(f64::MIN)).min(self.max.unwrap_or(f64::MAX));
                    if v.fract() == 0.0 { Value::Int(v as i64) } else { Value::Float(v) }
                }
                (kind, None) => kind.blank(),
            },
        }
    }
}

impl DataFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        let mut rows = Vec::new();
        for (key, value) in crate::surface::values(text)? {
            match (key.as_str(), value) {
                ("columns", Value::List(list)) if list.len() <= MAX_COLUMNS => {
                    for (i, value) in list.into_iter().enumerate() {
                        let column = column(value, i + 1)?;
                        if out.column(&column.name).is_some() {
                            return Err(format!("two columns are called '{}'", column.name));
                        }
                        out.columns.push(column);
                    }
                }
                ("rows", Value::List(list)) if list.len() <= MAX_ROWS => rows = list,
                ("columns" | "rows", Value::List(_)) => {
                    return Err(format!("{key}: too many (at most {MAX_COLUMNS} columns and {MAX_ROWS} rows)"));
                }
                (key, _) => return Err(format!("unknown or wrong '{key}' (allowed: [[columns]] and [[rows]])")),
            }
        }
        for (i, value) in rows.into_iter().enumerate() {
            let Value::Map(cells) = value else { return Err(format!("row {}: expected [[rows]]", i + 1)) };
            let mut row = Row::default();
            for (name, value) in cells {
                if name == "id" {
                    row.id = self::text(value, &format!("row {}: id", i + 1))?;
                } else {
                    row.cells.push((name, value));
                }
            }
            out.rows.push(row);
        }
        out.arrange();
        Ok(out)
    }

    /// Cells in the order of the columns; the ones without a column last.
    pub fn arrange(&mut self) {
        let place = |name: &str| self.columns.iter().position(|c| c.name == name).unwrap_or(usize::MAX);
        for row in &mut self.rows {
            row.cells.sort_by_key(|(name, _)| place(name));
        }
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    pub fn row(&self, id: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.id == id)
    }

    /// Everything that does not fit its column. Files and rows of other data files are not looked for.
    pub fn problems(&self) -> Vec<Problem> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (i, row) in self.rows.iter().enumerate() {
            let mut say = |column: &str, message: String| out.push(Problem { row: i, column: column.into(), message });
            if row.id.is_empty() {
                say("", "a row needs an id".into());
            } else if !seen.insert(row.id.as_str()) {
                say("", format!("two rows have the id '{}'", row.id));
            }
            for (name, value) in &row.cells {
                match self.column(name) {
                    None => say(name, format!("there is no column '{name}'")),
                    Some(column) => {
                        if let Err(e) = column.check(value) {
                            say(name, e);
                        } else if column.kind == ColumnKind::Row && column.of.is_empty() {
                            let ids: Vec<&Value> = if let Value::List(items) = value { items.iter().collect() } else { vec![value] };
                            for id in ids {
                                if let Value::Str(id) = id
                                    && !id.is_empty()
                                    && self.row(id).is_none()
                                {
                                    say(name, format!("there is no row '{id}'"));
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// The text of the file.
    pub fn write(&self) -> String {
        let mut out = String::new();
        for c in &self.columns {
            out.push_str(&format!("[[columns]]\nname = {}\nkind = {}\n", quoted(&c.name), quoted(c.kind.name())));
            let mut line = |name: &str, value: Option<Value>| {
                if let Some(value) = value {
                    out.push_str(&format!("{name} = {}\n", inline(&value)));
                }
            };
            let filled = |s: &String| (!s.is_empty()).then(|| Value::Str(s.clone()));
            line("list", c.list.then_some(Value::Bool(true)));
            line("note", filled(&c.note));
            line("of", filled(&c.of));
            line("options", (!c.options.is_empty()).then(|| Value::List(c.options.iter().cloned().map(Value::Str).collect())));
            line("min", c.min.map(Value::Float));
            line("max", c.max.map(Value::Float));
            line("default", c.default.clone());
            out.push('\n');
        }
        for row in &self.rows {
            out.push_str(&format!("[[rows]]\nid = {}\n", quoted(&row.id)));
            for (name, value) in &row.cells {
                out.push_str(&format!("{} = {}\n", key(name), inline(value)));
            }
            out.push('\n');
        }
        out.truncate(out.trim_end().len());
        out + "\n"
    }

    /// Another name for a column, in the rows too.
    pub fn rename_column(&mut self, from: &str, to: &str) {
        if let Some(column) = self.columns.iter_mut().find(|c| c.name == from) {
            column.name = to.into();
        }
        for row in &mut self.rows {
            for (name, _) in &mut row.cells {
                if name == from {
                    *name = to.into();
                }
            }
        }
    }

    /// Another id for a row, and in every cell of this file that names it.
    pub fn rename_row(&mut self, at: usize, to: &str) {
        let Some(row) = self.rows.get_mut(at) else { return };
        let from = std::mem::replace(&mut row.id, to.into());
        let own: Vec<String> =
            self.columns.iter().filter(|c| c.kind == ColumnKind::Row && c.of.is_empty()).map(|c| c.name.clone()).collect();
        let swap = |v: &mut Value| {
            if matches!(v, Value::Str(s) if !from.is_empty() && *s == from) {
                *v = Value::Str(to.into());
            }
        };
        for row in &mut self.rows {
            for (_, value) in row.cells.iter_mut().filter(|(name, _)| own.contains(name)) {
                match value {
                    Value::List(items) => items.iter_mut().for_each(swap),
                    value => swap(value),
                }
            }
        }
    }

    /// Puts a value in a cell; `None` empties it.
    pub fn put(&mut self, row: usize, column: &str, value: Option<Value>) {
        if let Some(row) = self.rows.get_mut(row) {
            row.cells.retain(|(name, _)| name != column);
            if let Some(value) = value {
                row.cells.push((column.into(), value));
            }
        }
        self.arrange();
    }
}
