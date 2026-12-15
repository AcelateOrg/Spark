//! The `--input` script format, shared by `spark run --input` and `spark report --input`: one event per line,
//! `FRAME key|mouse_button DOWN|UP NAME`, `FRAME mouse X Y`, `FRAME wheel AMOUNT`, `FRAME text STRING`; `#` starts a
//! comment. The frame is the logic frame the event belongs to (frames count from 1, like `time.frame`). Event kinds
//! and `down`/`up` are case-insensitive. One parser, so the two commands cannot drift apart on what they accept.

use spark_core::World;

/// One scripted input event.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    Key(spark_core::Key, bool),
    Button(spark_core::MouseButton, bool),
    Move(f32, f32),
    Wheel(f32),
    Text(String),
}

/// Parses a script into `(frame, event)` pairs sorted by frame (stable: same-frame events keep their order).
pub fn parse_input_script(src: &str) -> Result<Vec<(u64, InputEvent)>, String> {
    let mut out = Vec::new();
    for (n, line) in src.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |m: &str| format!("--input line {}: {m}: '{line}'", n + 1);
        let mut parts = line.split_whitespace();
        let frame: u64 = parts.next().and_then(|f| f.parse().ok()).ok_or_else(|| err("expected a frame number first"))?;
        let kind = parts.next().ok_or_else(|| err("missing event"))?.to_ascii_lowercase();
        let rest: Vec<&str> = parts.collect();
        let down = |s: Option<&&str>| match s.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("down" | "press") => Ok(true),
            Some("up" | "release") => Ok(false),
            _ => Err(err("expected down / up")),
        };
        let event = match kind.as_str() {
            "key" => {
                let name = rest.get(1).ok_or_else(|| err("missing key name"))?;
                let key = spark_core::Key::from_name(name).ok_or_else(|| err("unknown key"))?;
                InputEvent::Key(key, down(rest.first())?)
            }
            "mouse_button" | "button" => {
                let name = rest.get(1).ok_or_else(|| err("missing button name"))?;
                let button = spark_core::MouseButton::from_name(name).ok_or_else(|| err("unknown mouse button"))?;
                InputEvent::Button(button, down(rest.first())?)
            }
            "mouse" | "move" => {
                let x = rest.first().and_then(|v| v.parse().ok()).ok_or_else(|| err("expected X Y"))?;
                let y = rest.get(1).and_then(|v| v.parse().ok()).ok_or_else(|| err("expected X Y"))?;
                InputEvent::Move(x, y)
            }
            "wheel" => InputEvent::Wheel(rest.first().and_then(|v| v.parse().ok()).ok_or_else(|| err("expected an amount"))?),
            "text" => InputEvent::Text(rest.join(" ")),
            _ => return Err(err("unknown event (key, mouse_button, mouse, wheel, text)")),
        };
        out.push((frame, event));
    }
    out.sort_by_key(|e| e.0);
    Ok(out)
}

/// Sends one scripted event to the input of the frame about to run.
pub fn apply_input(world: &mut World, event: &InputEvent) {
    let input = &mut world.input;
    match event {
        InputEvent::Key(k, down) => input.key_event(*k, *down),
        InputEvent::Button(b, down) => input.mouse_button_event(*b, *down),
        InputEvent::Move(x, y) => input.mouse_moved(spark_core::Vec2::new(*x, *y)),
        InputEvent::Wheel(amount) => input.wheel_event(*amount),
        InputEvent::Text(text) => input.text_event(text),
    }
}
