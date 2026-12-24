//! Spark's small symbols. Coordinates use a 20-unit square with a two-unit optical inset.
//! Draw at device scale rather than rasterizing icon text: a transport glyph keeps its weight
//! and baseline when a label disappears or the window moves to another monitor.

use super::icon;
use eframe::egui::{Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, pos2, vec2};

type Point = (i8, i8);

struct Ink<'a> {
    painter: &'a Painter,
    center: Pos2,
    unit: f32,
    color: Color32,
    pen: Stroke,
}

impl Ink<'_> {
    fn at(&self, x: i8, y: i8) -> Pos2 {
        self.center + vec2(f32::from(x) - 10.0, f32::from(y) - 10.0) * self.unit
    }

    fn points(&self, path: &[Point]) -> Vec<Pos2> {
        path.iter().map(|&(x, y)| self.at(x, y)).collect()
    }

    fn line(&self, path: &[Point]) {
        if let &[(x, y), (u, v)] = path {
            self.painter.line_segment([self.at(x, y), self.at(u, v)], self.pen);
        } else {
            self.painter.line(self.points(path), self.pen);
        }
    }

    fn outline(&self, path: &[Point]) {
        self.painter.add(Shape::closed_line(self.points(path), self.pen));
    }

    fn plane(&self, path: &[Point], opacity: f32) {
        self.painter.add(Shape::convex_polygon(self.points(path), self.color.gamma_multiply(opacity), Stroke::NONE));
    }

    fn fill(&self, path: &[Point]) {
        self.plane(path, 1.0);
    }

    fn ring(&self, x: i8, y: i8, r: f32) {
        self.painter.circle_stroke(self.at(x, y), r * self.unit, self.pen);
    }

    fn dot(&self, x: i8, y: i8, r: f32) {
        self.painter.circle_filled(self.at(x, y), r * self.unit, self.color);
    }

    fn bar(&self, x: i8, y: i8, u: i8, v: i8) {
        let scale = self.painter.pixels_per_point();
        let align = |at: Pos2| pos2((at.x * scale).round() / scale, (at.y * scale).round() / scale);
        self.painter.rect_filled(Rect::from_min_max(align(self.at(x, y)), align(self.at(u, v))), 1.0, self.color);
    }

    fn frame(&self, x: i8, y: i8, u: i8, v: i8) {
        self.painter.rect_stroke(Rect::from_min_max(self.at(x, y), self.at(u, v)), 1.5, self.pen, eframe::egui::StrokeKind::Middle);
    }

    fn spark(&self, x: i8, y: i8, r: i8) {
        let k = (r / 3).max(1);
        let points = [(x - k, y - k), (x, y - r), (x + k, y - k), (x + r, y), (x + k, y + k), (x, y + r), (x - k, y + k), (x - r, y)];
        self.fill(&[points[0], points[2], points[4], points[6]]);
        for i in [0, 2, 4, 6] {
            self.fill(&[points[i], points[i + 1], points[(i + 2) % 8]]);
        }
    }

    fn cube(&self) {
        self.plane(&[(2, 6), (10, 2), (18, 6), (10, 10)], 0.34);
        self.plane(&[(2, 6), (10, 10), (10, 18), (2, 14)], 0.14);
        self.outline(&[(2, 6), (10, 2), (18, 6), (18, 14), (10, 18), (2, 14)]);
        self.line(&[(2, 6), (10, 10), (18, 6)]);
        self.line(&[(10, 10), (10, 18)]);
    }

    fn corners(&self) {
        for a in [-1, 1] {
            for b in [-1, 1] {
                self.line(&[(10 + 3 * a, 10 + 8 * b), (10 + 8 * a, 10 + 8 * b), (10 + 8 * a, 10 + 3 * b)]);
            }
        }
    }

    /// The outside can be a plain command, compact tool or object badge. Its caller owns
    /// hit testing, accessible text, and focus; icons never register a second interaction.
    fn draw(&self, glyph: &str) {
        use icon::*;
        match glyph {
            RUN => self.fill(&[(4, 2), (18, 10), (4, 18)]),
            PAUSE => {
                self.bar(4, 3, 8, 17);
                self.bar(12, 3, 16, 17);
            }
            STOP => self.bar(3, 3, 17, 17),
            STEP => {
                self.fill(&[(2, 3), (13, 10), (2, 17)]);
                self.bar(15, 3, 18, 17);
            }
            BREAKPOINT => {
                self.ring(10, 10, 7.0);
                self.dot(10, 10, 3.5);
            }
            STEP_OVER => {
                self.line(&[(2, 11), (4, 6), (8, 3), (12, 3), (16, 7)]);
                self.line(&[(17, 2), (17, 8), (11, 8)]);
                self.dot(10, 15, 2.5);
            }
            STEP_INTO => {
                self.line(&[(10, 2), (10, 11)]);
                self.line(&[(5, 7), (10, 12), (15, 7)]);
                self.dot(10, 17, 2.5);
            }
            STEP_OUT => {
                self.line(&[(10, 12), (10, 3)]);
                self.line(&[(5, 7), (10, 2), (15, 7)]);
                self.dot(10, 17, 2.5);
            }
            FIRST_FRAME => {
                self.frame(2, 3, 18, 17);
                self.bar(5, 6, 7, 14);
                self.fill(&[(10, 6), (16, 10), (10, 14)]);
            }
            RESTART => {
                self.line(&[(3, 7), (6, 3), (11, 2), (16, 5), (18, 10), (16, 15), (11, 18), (6, 17), (3, 13)]);
                self.line(&[(2, 2), (2, 8), (8, 8)]);
                self.fill(&[(9, 7), (15, 10), (9, 14)]);
            }
            RELOAD => {
                self.line(&[(3, 7), (6, 3), (12, 3), (17, 7)]);
                self.line(&[(12, 7), (17, 7), (17, 2)]);
                self.line(&[(17, 13), (14, 17), (8, 17), (3, 13)]);
                self.line(&[(8, 13), (3, 13), (3, 18)]);
            }
            BUILD => {
                self.fill(&[(2, 15), (10, 7), (13, 10), (5, 18)]);
                self.outline(&[(6, 5), (10, 2), (14, 3), (18, 7), (14, 11), (10, 6)]);
                self.plane(&[(9, 4), (12, 3), (17, 7), (14, 10)], 0.28);
            }
            CHECK | CHECK_MARK => {
                if glyph == CHECK {
                    self.ring(10, 10, 8.0);
                }
                self.line(&[(6, 10), (9, 13), (14, 7)]);
            }
            IMPORT => {
                self.line(&[(10, 2), (10, 13)]);
                self.line(&[(5, 8), (10, 13), (15, 8)]);
                self.line(&[(2, 12), (2, 17), (18, 17), (18, 12)]);
            }
            SAVE => {
                self.outline(&[(3, 2), (13, 2), (17, 6), (17, 18), (3, 18)]);
                self.bar(6, 2, 12, 7);
                self.line(&[(6, 17), (6, 11), (14, 11), (14, 17)]);
            }
            UNDO | REDO => {
                let x = if glyph == UNDO { 1 } else { -1 };
                self.line(&[(10 - 3 * x, 3), (10 - 8 * x, 8), (10 - 3 * x, 13)]);
                self.line(&[(10 - 7 * x, 8), (10 + 2 * x, 8), (10 + 6 * x, 10), (10 + 7 * x, 13), (10 + 7 * x, 17)]);
            }
            SEARCH => {
                self.ring(8, 8, 6.0);
                self.line(&[(12, 12), (18, 18)]);
            }
            SETTINGS => {
                self.outline(&[
                    (8, 2),
                    (12, 2),
                    (13, 5),
                    (17, 6),
                    (18, 10),
                    (16, 12),
                    (16, 16),
                    (12, 18),
                    (10, 16),
                    (7, 18),
                    (3, 15),
                    (4, 12),
                    (2, 10),
                    (3, 6),
                    (7, 5),
                ]);
                self.ring(10, 10, 3.0);
            }
            PLUS => {
                self.line(&[(3, 10), (17, 10)]);
                self.line(&[(10, 3), (10, 17)]);
            }
            CLOSE | ERROR => {
                if glyph == ERROR {
                    self.ring(10, 10, 8.0);
                }
                let s = if glyph == ERROR { 3 } else { 5 };
                self.line(&[(10 - s, 10 - s), (10 + s, 10 + s)]);
                self.line(&[(10 + s, 10 - s), (10 - s, 10 + s)]);
            }
            WARN => {
                self.outline(&[(10, 2), (19, 17), (1, 17)]);
                self.line(&[(10, 7), (10, 11)]);
                self.dot(10, 14, 1.1);
            }
            INFO => {
                self.ring(10, 10, 8.0);
                self.dot(10, 6, 1.2);
                self.line(&[(8, 10), (10, 10), (10, 14)]);
            }
            DOT => self.dot(10, 10, 3.5),
            MENU => {
                for x in [4, 10, 16] {
                    self.dot(x, 10, 1.6);
                }
            }
            TRASH => {
                self.line(&[(5, 6), (6, 18), (14, 18), (15, 6)]);
                self.line(&[(2, 5), (18, 5)]);
                self.line(&[(7, 4), (8, 2), (12, 2), (13, 4)]);
                self.line(&[(10, 8), (10, 15)]);
            }
            COPY => {
                self.frame(7, 7, 17, 18);
                self.line(&[(13, 4), (13, 2), (3, 2), (3, 13), (4, 13)]);
            }
            EXTERNAL => {
                self.line(&[(7, 5), (3, 5), (3, 17), (15, 17), (15, 13)]);
                self.line(&[(8, 12), (17, 3)]);
                self.line(&[(10, 3), (17, 3), (17, 10)]);
            }
            CARET_DOWN => self.line(&[(4, 7), (10, 13), (16, 7)]),
            CARET_RIGHT => self.line(&[(7, 4), (13, 10), (7, 16)]),
            ARROW_LEFT | ARROW_RIGHT => {
                let x = if glyph == ARROW_RIGHT { 1 } else { -1 };
                self.line(&[(3, 10), (17, 10)]);
                self.line(&[(10 + x, 4), (10 + 7 * x, 10), (10 + x, 16)]);
            }
            ROOT => {
                self.line(&[(17, 15), (8, 15), (8, 3)]);
                self.line(&[(3, 8), (8, 3), (13, 8)]);
            }
            HOME => {
                self.line(&[(2, 9), (10, 2), (18, 9)]);
                self.line(&[(4, 8), (4, 17), (8, 17), (8, 12), (12, 12), (12, 17), (16, 17), (16, 8)]);
            }
            FOLDER | FOLDER_OPEN | FOLDER_PLUS => {
                self.line(&[(2, 16), (2, 4), (8, 4), (10, 6), (17, 6), (17, 9)]);
                if glyph == FOLDER_OPEN {
                    self.plane(&[(5, 9), (19, 9), (16, 16), (2, 16)], 0.36);
                    self.outline(&[(5, 9), (19, 9), (16, 16), (2, 16)]);
                } else {
                    self.line(&[(17, 9), (17, 16), (2, 16)]);
                    if glyph == FOLDER_PLUS {
                        self.line(&[(7, 11), (13, 11)]);
                        self.line(&[(10, 8), (10, 14)]);
                    } else {
                        self.plane(&[(2, 8), (17, 8), (17, 16), (2, 16)], 0.26);
                    }
                }
            }
            FILE | FILE_TEXT | FILE_PLUS | SCRIPT => {
                self.outline(&[(4, 2), (12, 2), (16, 6), (16, 18), (4, 18)]);
                self.line(&[(11, 2), (11, 7), (16, 7)]);
                if glyph == SCRIPT {
                    self.line(&[(9, 10), (7, 12), (9, 14)]);
                    self.line(&[(12, 10), (14, 12), (12, 14)]);
                } else if glyph == FILE_PLUS {
                    self.line(&[(7, 12), (13, 12)]);
                    self.line(&[(10, 9), (10, 15)]);
                } else if glyph == FILE_TEXT {
                    self.line(&[(7, 10), (13, 10)]);
                    self.line(&[(7, 14), (11, 14)]);
                }
            }
            IMAGE => {
                self.frame(2, 3, 18, 17);
                self.dot(7, 7, 1.8);
                self.line(&[(2, 15), (7, 11), (10, 13), (14, 9), (18, 13)]);
            }
            CODE => {
                self.line(&[(6, 5), (2, 10), (6, 15)]);
                self.line(&[(14, 5), (18, 10), (14, 15)]);
                self.line(&[(12, 3), (8, 17)]);
            }
            LIST => {
                for y in [4, 10, 16] {
                    self.dot(3, y, 1.3);
                    self.line(&[(7, y), (18, y)]);
                }
            }
            SQUARES | GRID => {
                for x in [3, 12] {
                    for y in [3, 12] {
                        if glyph == SQUARES {
                            self.bar(x, y, x + 5, y + 5);
                        } else {
                            self.frame(x, y, x + 5, y + 5);
                        }
                    }
                }
            }
            SOUND => {
                self.line(&[(7, 14), (7, 5), (16, 3), (16, 12)]);
                self.line(&[(7, 8), (16, 6)]);
                self.dot(5, 15, 2.7);
                self.dot(14, 13, 2.7);
            }
            MODEL => {
                self.outline(&[(2, 14), (8, 2), (18, 6), (15, 17)]);
                self.line(&[(2, 14), (11, 11), (18, 6)]);
                self.line(&[(8, 2), (11, 11), (15, 17)]);
                self.plane(&[(2, 14), (8, 2), (11, 11)], 0.35);
            }
            SHADER => {
                self.fill(&[(12, 1), (3, 11), (10, 11)]);
                self.fill(&[(8, 19), (17, 9), (10, 9)]);
                self.line(&[(5, 10), (15, 10)]);
            }
            BUG => {
                self.frame(5, 5, 15, 17);
                self.line(&[(7, 2), (10, 5), (13, 2)]);
                self.line(&[(5, 9), (15, 9)]);
                self.line(&[(10, 9), (10, 14)]);
                for y in [7, 11, 15] {
                    self.line(&[(2, y), (5, y)]);
                    self.line(&[(15, y), (18, y)]);
                }
            }
            SCENE => {
                self.fill(&[(1, 6), (10, 2), (19, 6), (10, 10)]);
                for y in [10, 14] {
                    self.line(&[(2, y), (10, y + 4), (18, y)]);
                }
            }
            HIERARCHY => {
                self.bar(2, 2, 8, 8);
                self.line(&[(5, 7), (5, 16), (12, 16)]);
                self.line(&[(5, 10), (12, 10)]);
                self.bar(12, 8, 18, 12);
                self.bar(12, 14, 18, 18);
            }
            VIEWPORT => {
                self.outline(&[(2, 14), (4, 6), (7, 4), (13, 4), (16, 6), (18, 14), (16, 16), (12, 13), (8, 13), (4, 16)]);
                self.line(&[(5, 9), (9, 9)]);
                self.line(&[(7, 7), (7, 11)]);
                self.dot(12, 10, 1.1);
                self.dot(14, 8, 1.1);
            }
            CONSOLE => {
                self.frame(2, 3, 18, 17);
                self.line(&[(5, 7), (8, 10), (5, 13)]);
                self.line(&[(10, 13), (15, 13)]);
            }
            PROFILER => {
                self.bar(2, 10, 6, 17);
                self.bar(8, 3, 12, 17);
                self.bar(14, 7, 18, 17);
            }
            LIVE => {
                self.dot(10, 10, 1.8);
                for i in [-1, 1] {
                    self.line(&[(10 + i * 3, 7), (10 + i * 5, 10), (10 + i * 3, 13)]);
                    self.line(&[(10 + i * 5, 4), (10 + i * 8, 8), (10 + i * 8, 12), (10 + i * 5, 16)]);
                }
            }
            INSPECTOR => {
                for (y, x) in [(4, 8), (10, 13), (16, 6)] {
                    self.line(&[(2, y), (18, y)]);
                    self.bar(x - 2, y - 2, x + 2, y + 2);
                }
            }
            COMMAND => {
                self.frame(7, 7, 13, 13);
                for x in [2, 13] {
                    for y in [2, 13] {
                        self.frame(x, y, x + 5, y + 5);
                    }
                }
            }
            EYE | EYE_SLASH => {
                if glyph == EYE_SLASH {
                    self.line(&[(3, 2), (17, 18)]);
                    self.line(&[(6, 6), (2, 10), (6, 14), (10, 16), (13, 15)]);
                    self.line(&[(9, 4), (14, 6), (18, 10), (16, 13)]);
                } else {
                    self.outline(&[(2, 10), (6, 6), (10, 5), (14, 6), (18, 10), (14, 14), (10, 15), (6, 14)]);
                    self.dot(10, 10, 2.6);
                }
            }
            KEYBOARD => {
                self.frame(2, 4, 18, 16);
                for x in [5, 8, 11, 14] {
                    for y in [7, 10] {
                        self.dot(x, y, 0.9);
                    }
                }
                self.line(&[(7, 13), (13, 13)]);
            }
            LAYOUT => {
                self.frame(2, 3, 18, 17);
                self.line(&[(2, 8), (18, 8)]);
                self.line(&[(12, 8), (12, 17)]);
            }
            LOCK | LOCK_OPEN => {
                self.frame(4, 9, 16, 17);
                self.line(&[(6, 9), (6, 5), (8, 3), (12, 3), (14, 5)]);
                if glyph == LOCK {
                    self.line(&[(14, 5), (14, 9)]);
                }
                self.dot(10, 13, 1.5);
            }
            SEND => {
                self.fill(&[(2, 2), (19, 10), (6, 8)]);
                self.fill(&[(2, 18), (6, 12), (19, 10)]);
                self.fill(&[(9, 8), (19, 10), (9, 12)]);
            }
            BROOM_NEW => {
                self.line(&[(9, 4), (3, 4), (3, 17), (16, 17), (16, 10)]);
                self.fill(&[(6, 14), (7, 10), (15, 2), (18, 5), (10, 13)]);
            }
            ASSISTANT => {
                self.spark(8, 11, 8);
                self.spark(15, 5, 4);
                self.dot(16, 16, 1.2);
            }
            TEXT_T => {
                self.line(&[(6, 3), (14, 3)]);
                self.line(&[(10, 3), (10, 17)]);
                self.line(&[(6, 17), (14, 17)]);
            }
            SELECT => {
                self.outline(&[(3, 2), (17, 8), (11, 10), (16, 15), (13, 18), (8, 13), (6, 17)]);
                self.plane(&[(4, 4), (15, 8), (6, 14)], 0.28);
            }
            MOVE => {
                self.line(&[(2, 10), (18, 10)]);
                self.line(&[(10, 2), (10, 18)]);
                for i in [-1, 1] {
                    self.line(&[(7, 10 + i * 5), (10, 10 + i * 8), (13, 10 + i * 5)]);
                    self.line(&[(10 + i * 5, 7), (10 + i * 8, 10), (10 + i * 5, 13)]);
                }
            }
            ROTATE => {
                self.line(&[(17, 12), (14, 16), (10, 17), (5, 15), (3, 10), (5, 5), (10, 3), (14, 4), (17, 8)]);
                self.line(&[(12, 8), (17, 8), (17, 3)]);
                self.dot(10, 10, 1.4);
            }
            SCALE => {
                self.frame(2, 12, 8, 18);
                self.line(&[(8, 12), (17, 3)]);
                self.line(&[(10, 3), (17, 3), (17, 10)]);
            }
            WORLD => {
                self.ring(10, 10, 8.0);
                self.line(&[(2, 10), (18, 10)]);
                self.outline(&[(10, 2), (13, 7), (13, 13), (10, 18), (7, 13), (7, 7)]);
            }
            LOCAL => {
                for (x, y) in [(10, 3), (3, 15), (17, 15)] {
                    self.line(&[(10, 10), (x, y)]);
                    self.dot(x, y, 1.9);
                }
                self.dot(10, 10, 2.6);
            }
            SNAP => {
                self.outline(&[
                    (3, 3),
                    (7, 3),
                    (7, 11),
                    (9, 13),
                    (11, 13),
                    (13, 11),
                    (13, 3),
                    (17, 3),
                    (17, 12),
                    (14, 16),
                    (10, 17),
                    (6, 16),
                    (3, 12),
                ]);
                self.bar(3, 3, 7, 7);
                self.bar(13, 3, 17, 7);
            }
            MARKER => {
                self.outline(&[(10, 18), (5, 12), (4, 7), (6, 4), (10, 2), (14, 4), (16, 7), (15, 12)]);
                self.dot(10, 8, 2.3);
            }
            FRAME => self.corners(),
            CAMERA_RESET => {
                self.line(&[(8, 3), (5, 5), (3, 9), (4, 14), (9, 17), (13, 16), (17, 12)]);
                self.line(&[(2, 3), (8, 3), (8, 8)]);
                self.dot(13, 7, 3.8);
            }
            SPIN => {
                self.line(&[(6, 6), (2, 9), (2, 12), (6, 14), (14, 14), (18, 12), (18, 9), (14, 6)]);
                self.line(&[(10, 3), (10, 10)]);
                self.line(&[(9, 11), (13, 14), (9, 18)]);
            }
            LOOP => {
                self.line(&[(3, 10), (3, 6), (16, 6)]);
                self.line(&[(13, 2), (17, 6), (13, 10)]);
                self.line(&[(17, 10), (17, 14), (4, 14)]);
                self.line(&[(7, 10), (3, 14), (7, 18)]);
            }
            VOLUME | MUTE => {
                self.fill(&[(5, 7), (11, 2), (11, 18), (5, 13)]);
                self.bar(2, 7, 6, 13);
                if glyph == VOLUME {
                    self.line(&[(14, 7), (15, 10), (14, 13)]);
                    self.line(&[(16, 4), (18, 8), (18, 12), (16, 16)]);
                } else {
                    self.line(&[(13, 8), (18, 13)]);
                    self.line(&[(13, 13), (18, 8)]);
                }
            }
            EMPTY => {
                for i in [-1, 1] {
                    for j in [-1, 1] {
                        self.line(&[(10 + i * 2, 10 + j * 7), (10 + i * 5, 10 + j * 5), (10 + i * 7, 10 + j * 2)]);
                    }
                }
            }
            CUBE => self.cube(),
            SPHERE => {
                self.ring(10, 10, 8.0);
                self.line(&[(2, 10), (5, 12), (10, 13), (15, 12), (18, 10)]);
                self.line(&[(10, 2), (13, 6), (14, 10), (13, 14), (10, 18)]);
            }
            CYLINDER => {
                self.outline(&[(3, 5), (6, 3), (14, 3), (17, 5), (17, 15), (14, 17), (6, 17), (3, 15)]);
                self.line(&[(3, 5), (6, 7), (14, 7), (17, 5)]);
                self.plane(&[(3, 5), (6, 3), (14, 3), (17, 5), (14, 7), (6, 7)], 0.25);
            }
            PLANE => {
                let top = [(2, 12), (8, 5), (18, 8), (12, 15)];
                self.plane(&top, 0.28);
                self.outline(&top);
            }
            QUAD => {
                self.frame(3, 3, 17, 17);
                self.plane(&[(3, 3), (17, 17), (3, 17)], 0.36);
                self.line(&[(3, 3), (17, 17)]);
            }
            POINT_LIGHT => {
                self.outline(&[(7, 14), (4, 9), (5, 5), (8, 3), (12, 3), (15, 5), (16, 9), (13, 14)]);
                self.line(&[(7, 17), (13, 17)]);
                self.dot(10, 9, 2.1);
            }
            SPOT_LIGHT => {
                self.fill(&[(2, 6), (6, 2), (11, 7), (7, 11)]);
                self.line(&[(7, 11), (15, 18), (18, 15), (11, 7)]);
                self.line(&[(5, 13), (13, 5)]);
            }
            CAMERA => {
                self.frame(2, 5, 12, 15);
                self.fill(&[(12, 9), (18, 5), (18, 15), (12, 11)]);
                self.dot(6, 9, 1.4);
            }
            PREFAB => {
                self.outline(&[(3, 5), (10, 2), (17, 5), (17, 15), (10, 18), (3, 15)]);
                self.line(&[(3, 5), (10, 8), (17, 5)]);
                self.line(&[(10, 8), (10, 18)]);
                self.plane(&[(10, 8), (17, 5), (17, 15), (10, 18)], 0.4);
                self.line(&[(6, 4), (13, 7), (13, 11)]);
            }
            MATERIAL => {
                self.ring(10, 10, 8.0);
                self.plane(&[(4, 15), (15, 4), (18, 9), (16, 15), (11, 18)], 0.52);
                self.dot(7, 7, 1.9);
            }
            BODY | BODY_2D => {
                if glyph == BODY {
                    self.outline(&[(6, 3), (14, 3), (18, 10), (14, 17), (6, 17), (2, 10)]);
                } else {
                    self.frame(3, 3, 17, 17);
                }
                self.dot(10, 10, 3.3);
            }
            VEHICLE => {
                self.outline(&[(2, 14), (2, 10), (4, 8), (6, 4), (14, 4), (16, 8), (18, 10), (18, 14)]);
                self.line(&[(4, 8), (16, 8)]);
                for x in [5, 15] {
                    self.dot(x, 11, 1.2);
                    self.bar(x - 2, 14, x + 2, 17);
                }
            }
            CLOTH => {
                self.line(&[(3, 18), (3, 3), (9, 3), (12, 5), (17, 4), (17, 12), (12, 13), (9, 11), (3, 11)]);
                self.plane(&[(4, 3), (9, 3), (9, 11), (4, 11)], 0.32);
            }
            PARTICLES => {
                self.spark(13, 7, 6);
                self.line(&[(9, 10), (2, 17)]);
                self.dot(4, 7, 1.6);
                self.dot(12, 15, 1.8);
                self.dot(17, 17, 1.2);
            }
            ANIMATOR => {
                self.dot(13, 4, 2.3);
                self.line(&[(3, 8), (7, 6), (11, 8), (14, 11), (18, 10)]);
                self.line(&[(11, 8), (8, 12), (13, 14), (13, 18)]);
                self.line(&[(8, 12), (6, 16), (2, 16)]);
            }
            CAMERA_RIG => {
                self.frame(4, 2, 16, 10);
                self.ring(10, 6, 2.0);
                self.line(&[(4, 18), (10, 11), (16, 18)]);
                self.line(&[(10, 11), (10, 18)]);
            }
            DECAL => {
                self.outline(&[(3, 3), (17, 3), (17, 11), (11, 17), (3, 17)]);
                self.fill(&[(10, 10), (17, 10), (10, 17)]);
                self.dot(7, 7, 1.8);
            }
            PROBE => {
                self.ring(10, 10, 7.5);
                self.plane(&[(3, 10), (17, 10), (15, 15), (10, 18), (5, 15)], 0.40);
                self.line(&[(3, 10), (17, 10)]);
                self.line(&[(6, 7), (9, 5)]);
                self.line(&[(11, 14), (14, 12)]);
            }
            TERRAIN => {
                self.outline(&[(1, 16), (8, 4), (12, 11), (15, 7), (19, 16)]);
                self.fill(&[(5, 10), (8, 4), (11, 10)]);
                self.line(&[(9, 16), (12, 11)]);
            }
            WATER => {
                for y in [5, 10, 15] {
                    self.line(&[(2, y + 1), (5, y - 1), (8, y + 1), (12, y - 1), (15, y + 1), (18, y - 1)]);
                }
            }
            FOLIAGE => {
                self.line(&[(10, 18), (10, 8)]);
                self.fill(&[(10, 10), (4, 8), (2, 3), (8, 4)]);
                self.outline(&[(10, 13), (16, 11), (18, 6), (12, 7)]);
            }
            HAIR => {
                self.line(&[(4, 4), (3, 9), (5, 13), (4, 18)]);
                self.line(&[(8, 3), (7, 8), (9, 13), (8, 18)]);
                self.line(&[(12, 3), (11, 8), (13, 13), (12, 18)]);
                self.line(&[(16, 4), (15, 9), (17, 13), (16, 18)]);
            }
            DESTRUCTIBLE => {
                self.frame(3, 3, 17, 17);
                self.line(&[(12, 3), (8, 9), (12, 11), (8, 17)]);
                self.line(&[(3, 9), (8, 9)]);
                self.line(&[(12, 11), (17, 11)]);
            }
            TRAIL => {
                self.line(&[(2, 5), (7, 5), (13, 9)]);
                self.line(&[(2, 10), (11, 10)]);
                self.line(&[(2, 15), (7, 15), (13, 11)]);
                self.dot(15, 10, 3.2);
            }
            SPLINE => {
                self.line(&[(3, 15), (5, 9), (9, 6), (16, 5)]);
                self.bar(1, 13, 5, 17);
                self.bar(14, 3, 18, 7);
                self.dot(9, 6, 2.1);
                self.line(&[(3, 15), (3, 4), (16, 5)]);
            }
            NAV_AGENT => {
                self.outline(&[(3, 8), (17, 3), (12, 17), (10, 10)]);
                self.plane(&[(10, 10), (17, 3), (12, 17)], 0.47);
            }
            NAV_OBSTACLE => {
                self.frame(2, 5, 18, 12);
                self.bar(4, 12, 6, 17);
                self.bar(14, 12, 16, 17);
                for x in [3, 9] {
                    self.line(&[(x, 12), (x + 5, 5)]);
                }
            }
            BRUSH => {
                self.outline(&[(7, 11), (15, 2), (18, 2), (18, 5), (10, 13)]);
                self.fill(&[(2, 18), (4, 16), (4, 13), (6, 11), (9, 12), (10, 15), (8, 17)]);
            }
            FILL => {
                self.outline(&[(2, 10), (10, 2), (17, 9), (9, 17)]);
                self.line(&[(4, 2), (10, 8)]);
                self.plane(&[(2, 10), (16, 10), (9, 17)], 0.55);
                self.fill(&[(17, 12), (19, 16), (17, 18), (15, 16)]);
            }
            PICK => {
                self.line(&[(9, 6), (15, 12)]);
                self.outline(&[(10, 7), (3, 14), (3, 17), (6, 17), (13, 10)]);
                self.fill(&[(10, 6), (15, 1), (18, 2), (19, 5), (14, 10)]);
            }
            ERASER => {
                self.outline(&[(2, 12), (12, 2), (18, 8), (9, 17), (7, 17)]);
                self.line(&[(6, 8), (12, 14)]);
                self.line(&[(7, 17), (18, 17)]);
            }
            COMPONENT => {
                self.outline(&[
                    (3, 6),
                    (7, 6),
                    (7, 3),
                    (10, 2),
                    (12, 4),
                    (12, 6),
                    (15, 6),
                    (15, 9),
                    (18, 9),
                    (18, 14),
                    (15, 14),
                    (15, 17),
                    (3, 17),
                ]);
                self.dot(8, 12, 2.1);
            }
            ENVIRONMENT => {
                self.ring(13, 7, 4.0);
                self.line(&[(5, 16), (2, 14), (3, 11), (6, 10), (7, 7), (10, 7), (13, 12), (16, 12), (18, 14), (16, 16), (5, 16)]);
            }
            GIT => {
                self.ring(6, 4, 2.0);
                self.ring(6, 16, 2.0);
                self.ring(15, 6, 2.0);
                self.line(&[(6, 6), (6, 14)]);
                self.line(&[(15, 8), (14, 10), (6, 13)]);
            }
            PEOPLE => {
                self.ring(7, 6, 2.6);
                self.ring(15, 8, 2.0);
                self.line(&[(2, 16), (3, 12), (7, 11), (11, 12), (12, 16), (2, 16)]);
                self.line(&[(14, 13), (17, 13), (18, 16), (15, 16)]);
            }
            TAG => {
                self.outline(&[(3, 3), (11, 3), (18, 10), (10, 18), (3, 11)]);
                self.dot(7, 7, 1.8);
            }
            // Third-party or unknown names must never expose an unrenderable private-use glyph.
            _ => self.spark(10, 10, 8),
        }
    }
}

/// Keep the optical centre of every symbol aligned to the physical pixel grid.
pub fn symbol(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32) {
    if size <= 0.0 || !size.is_finite() || !center.is_finite() || color == Color32::TRANSPARENT {
        return;
    }
    let scale = painter.pixels_per_point();
    let px = (size * scale).round().max(1.0);
    let align = |v: f32| ((v * scale - px * 0.5).round() + px * 0.5) / scale;
    let center = pos2(align(center.x), align(center.y));
    let unit = px / (20.0 * scale);
    let pen = Stroke::new((px * 0.09375).clamp(1.25, 4.0) / scale, color);
    Ink { painter, center, unit, color, pen }.draw(glyph);
}

/// Stand-alone symbol: the enclosing row owns the accessible name and action.
pub fn symbol_label(ui: &mut Ui, glyph: &str, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if ui.is_rect_visible(rect) {
        symbol(ui.painter(), rect.center(), glyph, size, color);
    }
    response
}
