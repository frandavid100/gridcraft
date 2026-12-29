//! Paths of lines and curves, transparency, and turned drawing.

use std::fmt::Write as _;

use super::{JOIN_ROUND, Page, Point, Rgb, dash_values, finite, n};

/// A step of a path, in page coordinates (points from the top left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathStep {
    Move([f32; 2]),
    Line([f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// An outline: its color, width and dashes (`[on, off, …]`; empty for a solid one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathStroke<'a> {
    pub color: Rgb,
    pub width: f32,
    pub dash: &'a [f32],
}

impl Page {
    fn steps(&self, steps: &[PathStep]) -> Option<String> {
        let mut s = String::new();
        // A path has to start with a move.
        if !matches!(steps.first(), Some(PathStep::Move(_))) || steps.len() < 2 {
            return None;
        }
        let mut put = |points: &[[f32; 2]], op: &str| {
            for p in points {
                let _ = write!(s, "{} {} ", n(p[0]), n(self.y(p[1])));
            }
            s.push_str(op);
            s.push(' ');
            points.iter().all(|p| finite(p))
        };
        let sound = steps.iter().all(|step| match *step {
            PathStep::Move(p) => put(&[p], "m"),
            PathStep::Line(p) => put(&[p], "l"),
            PathStep::Cubic(a, b, p) => put(&[a, b, p], "c"),
            PathStep::Close => put(&[], "h"),
        });
        sound.then_some(s)
    }

    /// Fills and strokes a path (round joins). `even_odd` leaves holes where its parts overlap.
    pub fn draw_path(&mut self, steps: &[PathStep], even_odd: bool, fill: Option<Rgb>, stroke: Option<PathStroke>) {
        if (fill.is_none() && stroke.is_none()) || self.full() {
            return;
        }
        let Some(path) = self.steps(steps) else { return };
        let mut s = String::new();
        if let Some(f) = fill {
            self.set_fill(&mut s, f);
        }
        if let Some(line) = stroke {
            self.set_stroke(&mut s, line.color, line.width, &dash_values(line.dash), JOIN_ROUND);
        }
        s.push_str(&path);
        s.push_str(match (fill.is_some(), stroke.is_some(), even_odd) {
            (true, true, false) => "B",
            (true, true, true) => "B*",
            (true, false, false) => "f",
            (true, false, true) => "f*",
            _ => "S",
        });
        self.op(&s);
    }

    /// Intersects the clip with a path (until the next [`Page::restore`]).
    pub fn clip_path(&mut self, steps: &[PathStep], even_odd: bool) {
        if let Some(path) = self.steps(steps) {
            self.op(&format!("{path}{} n", if even_odd { "W*" } else { "W" }));
        }
    }

    /// Opacity of what is drawn until the next [`Page::restore`], from 0 to 1.
    pub fn set_alpha(&mut self, alpha: f32) {
        // A `save` past the nesting limit is ignored: nothing would end this.
        if self.saved.is_empty() || self.refused > 0 || !alpha.is_finite() {
            return;
        }
        let percent = (alpha.clamp(0.0, 1.0) * 100.0).round() as u8;
        self.alphas.insert(percent);
        self.op(&format!("/Ga{percent} gs"));
    }

    /// Turns what is drawn until the next [`Page::restore`] about `center`: first the flips, then
    /// `degrees` clockwise.
    pub fn turn(&mut self, center: Point, degrees: f32, flip_h: bool, flip_v: bool) {
        if self.saved.is_empty() || self.refused > 0 || !finite(&[center.x, center.y, degrees]) {
            return;
        }
        let (sin, cos) = (-degrees.to_radians()).sin_cos();
        let (fx, fy) = (if flip_h { -1.0 } else { 1.0 }, if flip_v { -1.0 } else { 1.0 });
        let (a, b, c, d) = (cos * fx, sin * fx, -sin * fy, cos * fy);
        let (x, y) = (center.x, self.y(center.y));
        let (e, f) = (x - a * x - c * y, y - b * x - d * y);
        // More digits than coordinates have, as they multiply them.
        self.op(&format!("{a:.6} {b:.6} {c:.6} {d:.6} {e:.3} {f:.3} cm"));
    }

    /// Maps what is drawn until the next [`Page::restore`], in page coordinates: `x' = a·x + c·y + e`
    /// and `y' = b·x + d·y + f`.
    pub fn transform(&mut self, [a, b, c, d, e, f]: [f32; 6]) {
        if self.saved.is_empty() || self.refused > 0 || !finite(&[a, b, c, d, e, f]) {
            return;
        }
        // The page's y goes down and the file's up.
        let h = self.height;
        self.op(&format!("{a:.8} {:.8} {:.8} {d:.8} {:.3} {:.3} cm", -b, -c, c * h + e, h - d * h - f));
    }

    /// The graphics states of the page's resources.
    pub(super) fn alpha_states(&self) -> String {
        if self.alphas.is_empty() {
            return String::new();
        }
        let mut s = String::from(" /ExtGState << ");
        for percent in &self.alphas {
            let v = n(f32::from(*percent) / 100.0);
            let _ = write!(s, "/Ga{percent} << /ca {v} /CA {v} >> ");
        }
        s + ">>"
    }
}
