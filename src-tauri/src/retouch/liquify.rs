use rayon::prelude::*;
use serde::Deserialize;

use crate::masks::generation::SubMask;
use crate::masks::shapes::BrushLine;

const DAB_SPACING: f32 = 0.15;
const CLICK_AMOUNT: f32 = 0.45;
const PUSH_STRENGTH: f32 = 0.6;
const PINCH_STRENGTH: f32 = 0.45;
const EXPAND_STRENGTH: f32 = 0.3;
const TWIRL_STRENGTH: f32 = 1.4;
const RECONSTRUCT_STRENGTH: f32 = 5.0;
const MAX_FIELD_SIDE: f32 = 2048.0;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Push,
    Pinch,
    Expand,
    Twirl,
    Reconstruct,
}

impl Mode {
    fn from_name(name: &str) -> Self {
        match name {
            "pinch" => Self::Pinch,
            "expand" => Self::Expand,
            "twirl" => Self::Twirl,
            "reconstruct" => Self::Reconstruct,
            _ => Self::Push,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiquifyParameters {
    #[serde(default)]
    lines: Vec<BrushLine>,
    #[serde(default = "default_pressure")]
    pressure: f32,
    #[serde(default)]
    liquify_mode: String,
    #[serde(default)]
    mirrored: bool,
}

fn default_pressure() -> f32 {
    50.0
}

struct Stroke<'a> {
    line: &'a BrushLine,
    mode: Mode,
    pressure: f32,
    turn: f32,
}

struct Dab {
    x: f32,
    y: f32,
    step: (f32, f32),
    radius: f32,
    inner_radius: f32,
    amount: f32,
    strength: f32,
    mode: Mode,
    turn: f32,
}

fn stroke_dabs(stroke: &Stroke) -> Vec<Dab> {
    let radius = stroke.line.brush_size / 2.0;
    let dab = |x: f32, y: f32, step: (f32, f32), amount: f32| Dab {
        x,
        y,
        step,
        radius,
        inner_radius: radius * (1.0 - stroke.line.feather.clamp(0.01, 1.0)),
        amount,
        strength: stroke.pressure,
        mode: stroke.mode,
        turn: stroke.turn,
    };
    let points: Vec<(f32, f32)> = stroke
        .line
        .points
        .iter()
        .map(|point| (point.x as f32, point.y as f32))
        .collect();
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return Vec::new();
    };

    let spacing = (DAB_SPACING * radius).max(0.5);
    let mut dabs = Vec::new();
    let mut previous = first;
    let mut travelled = 0.0_f32;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        if length < 1e-3 {
            continue;
        }
        let mut s = 0.0_f32;
        loop {
            if s + spacing - travelled > length {
                travelled += length - s;
                break;
            }
            s += (spacing - travelled).max(0.0);
            travelled = 0.0;
            let t = s / length;
            let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            dabs.push(dab(x, y, (x - previous.0, y - previous.1), DAB_SPACING));
            previous = (x, y);
        }
    }

    if dabs.is_empty() {
        let step = (last.0 - first.0, last.1 - first.1);
        let amount = if points.len() == 1 {
            CLICK_AMOUNT
        } else {
            (step.0.hypot(step.1) / radius.max(1.0)).clamp(0.05, CLICK_AMOUNT)
        };
        dabs.push(dab(last.0, last.1, step, amount));
    }
    dabs
}

fn falloff(dist: f32, radius: f32, inner_radius: f32) -> f32 {
    if dist <= inner_radius {
        return 1.0;
    }
    let t = (dist - inner_radius) / (radius - inner_radius).max(1e-3);
    let c = 0.5 * (1.0 + (t * std::f32::consts::PI).cos());
    c * c
}

pub struct Field {
    pub origin: (f32, f32),
    pub spacing: f32,
    pub size: (usize, usize),
    pub data: Vec<[f32; 2]>,
}

impl Field {
    fn node(&self, i: i64, j: i64) -> [f32; 2] {
        if i < 0 || j < 0 || i >= self.size.0 as i64 || j >= self.size.1 as i64 {
            return [0.0, 0.0];
        }
        self.data[j as usize * self.size.0 + i as usize]
    }

    pub fn at_node(&self, gx: f32, gy: f32) -> [f32; 2] {
        let (i, j) = (gx.floor() as i64, gy.floor() as i64);
        let (tx, ty) = (gx - i as f32, gy - j as f32);
        let (a, b) = (self.node(i, j), self.node(i + 1, j));
        let (c, d) = (self.node(i, j + 1), self.node(i + 1, j + 1));
        let lerp = |k: usize| {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bottom = c[k] + (d[k] - c[k]) * tx;
            top + (bottom - top) * ty
        };
        [lerp(0), lerp(1)]
    }

    fn sample(&self, x: f32, y: f32) -> [f32; 2] {
        self.at_node(
            (x - self.origin.0) / self.spacing,
            (y - self.origin.1) / self.spacing,
        )
    }

    pub fn extent(&self) -> (f32, f32, f32, f32) {
        (
            self.origin.0,
            self.origin.1,
            self.origin.0 + (self.size.0 - 1) as f32 * self.spacing,
            self.origin.1 + (self.size.1 - 1) as f32 * self.spacing,
        )
    }

    fn displaced(&self, dab: &Dab, i: usize, j: usize) -> [f32; 2] {
        let current = self.data[j * self.size.0 + i];
        let px = self.origin.0 + i as f32 * self.spacing;
        let py = self.origin.1 + j as f32 * self.spacing;
        let (rx, ry) = (px - dab.x, py - dab.y);
        let dist = rx.hypot(ry);
        if dist >= dab.radius {
            return current;
        }
        let weight = falloff(dist, dab.radius, dab.inner_radius) * dab.strength;
        let offset = match dab.mode {
            Mode::Push => (
                -dab.step.0 * weight * PUSH_STRENGTH,
                -dab.step.1 * weight * PUSH_STRENGTH,
            ),
            Mode::Pinch => {
                let s = weight * dab.amount * PINCH_STRENGTH;
                (rx * s, ry * s)
            }
            Mode::Expand => {
                let s = -weight * dab.amount * EXPAND_STRENGTH;
                (rx * s, ry * s)
            }
            Mode::Twirl => {
                let angle = weight * dab.amount * TWIRL_STRENGTH * dab.turn;
                let (sin, cos) = angle.sin_cos();
                (rx * cos - ry * sin - rx, rx * sin + ry * cos - ry)
            }
            Mode::Reconstruct => {
                let keep = 1.0 - (weight * dab.amount * RECONSTRUCT_STRENGTH).min(1.0);
                return [current[0] * keep, current[1] * keep];
            }
        };
        let previous = self.sample(px + offset.0, py + offset.1);
        [offset.0 + previous[0], offset.1 + previous[1]]
    }

    fn apply(&mut self, dab: &Dab) {
        let to_index = |v: f32, origin: f32, max: usize| {
            (((v - origin) / self.spacing).max(0.0) as usize).min(max - 1)
        };
        let i0 = to_index(dab.x - dab.radius, self.origin.0, self.size.0);
        let i1 = to_index(
            dab.x + dab.radius + self.spacing,
            self.origin.0,
            self.size.0,
        );
        let j0 = to_index(dab.y - dab.radius, self.origin.1, self.size.1);
        let j1 = to_index(
            dab.y + dab.radius + self.spacing,
            self.origin.1,
            self.size.1,
        );
        let field = &*self;
        let updated: Vec<[f32; 2]> = (j0..=j1)
            .into_par_iter()
            .flat_map_iter(|j| (i0..=i1).map(move |i| field.displaced(dab, i, j)))
            .collect();
        let width = i1 - i0 + 1;
        for (row, values) in updated.chunks(width).enumerate() {
            let start = (j0 + row) * self.size.0 + i0;
            self.data[start..start + width].copy_from_slice(values);
        }
    }
}

pub fn displacement_field(sub_masks: &[SubMask]) -> Option<Field> {
    let parameters: Vec<LiquifyParameters> = sub_masks
        .iter()
        .filter(|sub| sub.visible && sub.mask_type == "liquify")
        .filter_map(|sub| serde_json::from_value(sub.parameters.clone()).ok())
        .collect();
    let strokes: Vec<Stroke> = parameters
        .iter()
        .flat_map(|parameters| {
            let mode = Mode::from_name(&parameters.liquify_mode);
            let pressure = (parameters.pressure / 100.0).clamp(0.01, 1.0);
            let turn = if parameters.mirrored { -1.0 } else { 1.0 };
            parameters.lines.iter().map(move |line| Stroke {
                line,
                mode: match line.tool.as_str() {
                    "eraser" => Mode::Reconstruct,
                    _ => mode,
                },
                pressure,
                turn,
            })
        })
        .collect();
    let dabs: Vec<Dab> = strokes.iter().flat_map(stroke_dabs).collect();
    let min_radius = dabs.iter().map(|d| d.radius).reduce(f32::min)?;
    if min_radius <= 0.0 {
        return None;
    }
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for dab in &dabs {
        (min_x, max_x) = (min_x.min(dab.x - dab.radius), max_x.max(dab.x + dab.radius));
        (min_y, max_y) = (min_y.min(dab.y - dab.radius), max_y.max(dab.y + dab.radius));
    }

    let spacing = (min_radius / 6.0)
        .clamp(1.0, 4.0)
        .max((max_x - min_x).max(max_y - min_y) / MAX_FIELD_SIDE);
    let cols = ((max_x - min_x) / spacing).ceil() as usize + 5;
    let rows = ((max_y - min_y) / spacing).ceil() as usize + 5;
    let mut field = Field {
        origin: (min_x - 2.0 * spacing, min_y - 2.0 * spacing),
        spacing,
        size: (cols, rows),
        data: vec![[0.0, 0.0]; cols * rows],
    };
    for dab in &dabs {
        field.apply(dab);
    }
    field
        .data
        .iter()
        .any(|d| d[0] != 0.0 || d[1] != 0.0)
        .then_some(field)
}
