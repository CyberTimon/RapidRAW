use serde::Deserialize;
use wgpu::util::DeviceExt;

use crate::effects::motion_blur::{self, Flow, MotionBlurPipelines};
use crate::render::gpu::compute::{
    self, Bind, ComputeEncoder, Grid, Group, IMAGE_FORMAT, Out, Slot, Tex,
};
use crate::render::gpu::context::GpuContext;
use crate::video::ffmpeg::PixelLayout;
use crate::video::gpu::luma_weights;
use crate::video::model::{Direction, Transition, TransitionKind, seconds};

const MAX_LAYER_TAPS: f32 = 4.0;
const MAX_PIN_TAPS: u32 = 8;
const MIN_DEPTH: f64 = 1e-9;
const MIN_REDUCED_SIGMA: f32 = 3.0;
const SHUTTER: f32 = 1.0 / 40.0;
const MAX_EXPOSURE: f32 = 0.2;
const MIN_SECONDS: f32 = 0.05;
const CUT_OVERLAP: f32 = 0.2;
const WIPE_FEATHER: f32 = 0.04;
const ZOOM_DEPTH: f32 = std::f32::consts::LN_2;
const SPIN_ANGLE: f32 = std::f32::consts::PI;
const SPIN_ZOOM: f32 = 0.15;
const SHAKE_OVERLAP: f32 = 0.06;
const SHAKE_ZOOM: f32 = 0.12;
const SHAKE_SHIFT: f32 = 0.035;
const SHAKE_TURN: f32 = 0.03;
const SHAKE_WAVES: f32 = 3.0;
const FLASH_OVERLAP: f32 = 0.1;
const FLASH_RISE: f32 = 0.1;
const FLASH_FALL: f32 = 0.14;
const FLASH_STOPS: f32 = 3.0;
const FLASH_GLOW: f32 = 0.5;
const FLASH_SIGMA: f32 = 48.0;
const FLASH_FLOOR: f32 = 0.01;
const GLITCH_WIDTH: f32 = 0.12;
const GLITCH_RATE: f32 = 15.0;
const GLITCH_SHIFT: f32 = 0.08;
const GLITCH_SPLIT: f32 = 0.008;
const GLITCH_BLOCKS: f32 = 9.0;
const GLITCH_LINES: f32 = 54.0;
const GLITCH_NOISE: f32 = 0.08;
const GLITCH_BLOCK_ODDS: f32 = 0.45;
const GLITCH_LINE_ODDS: f32 = 0.25;
const GLITCH_SWAP: f32 = 0.25;
const GLITCH_JITTER: f32 = 0.5;
const LUMA_SIGMA: f32 = 12.0;
const LUMA_SOFTNESS: f32 = 0.3;
const BACKDROP_SIGMA: f32 = 0.03;
const BACKDROP_DIM: f32 = 0.35;
const SQRT3_HALF: f32 = 0.866_025_4;
const PACK_ROW_WORDS: u32 = 4096;
const PACK_RGBA8: u32 = 0;
const PACK_RGB48: u32 = 1;
const PACK_YUV_PLANAR: u32 = 2;
const PACK_YUV_INTERLEAVED: u32 = 3;
const SCRATCH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const STILL_REACH: f64 = 0.5;
const BLUR_MARGIN: f64 = 0.6;
const SERIES_LIMIT: f64 = 1.0e-4;
const WINDOW_STEP: u32 = 256;
const MARGIN_STEP: u32 = 64;
const IDENTITY: Affine = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

type Affine = [[f64; 3]; 2];
type Projective = [[f64; 3]; 3];
type Rect = [f64; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    SoftLight,
    Add,
    Difference,
    Darken,
    Lighten,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    pub bounds: [f32; 4],
    pub to_frame: [[f32; 3]; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub canvas_to_layer: [[f32; 3]; 2],
    pub perspective: Option<[f32; 3]>,
    pub coverage: Option<Coverage>,
    pub opacity: f32,
    pub blend: BlendMode,
}

impl Placement {
    pub fn fit(canvas: (u32, u32), layer: (u32, u32)) -> Self {
        Self::centered(canvas, layer, f32::min)
    }

    pub fn cover(canvas: (u32, u32), layer: (u32, u32)) -> Self {
        Self::centered(canvas, layer, f32::max)
    }

    fn centered(canvas: (u32, u32), layer: (u32, u32), pick: fn(f32, f32) -> f32) -> Self {
        let scale = pick(
            canvas.0 as f32 / layer.0.max(1) as f32,
            canvas.1 as f32 / layer.1.max(1) as f32,
        );
        let offset = |canvas: u32, layer: u32| (canvas as f32 - layer as f32 * scale) * 0.5;
        Self {
            canvas_to_layer: [
                [1.0 / scale, 0.0, -offset(canvas.0, layer.0) / scale],
                [0.0, 1.0 / scale, -offset(canvas.1, layer.1) / scale],
            ],
            perspective: None,
            coverage: None,
            opacity: 1.0,
            blend: BlendMode::Normal,
        }
    }

    pub fn projective(
        canvas_to_layer: Projective,
        coverage: Option<Coverage>,
        opacity: f32,
        blend: BlendMode,
    ) -> Self {
        let largest = canvas_to_layer
            .iter()
            .flatten()
            .fold(0.0f64, |largest, value| largest.max(value.abs()))
            .max(MIN_DEPTH);
        let [x, y, w] = canvas_to_layer.map(|row| row.map(|value| (value / largest) as f32));
        Self {
            canvas_to_layer: [x, y],
            perspective: Some(w),
            coverage,
            opacity,
            blend,
        }
    }

    fn matrix(&self) -> Projective {
        let [x, y] = self.canvas_to_layer.map(|row| row.map(f64::from));
        [
            x,
            y,
            self.perspective
                .map_or([0.0, 0.0, 1.0], |row| row.map(f64::from)),
        ]
    }

    fn shifted(&self, [ox, oy]: [f32; 2]) -> Self {
        let [x, y] = self.canvas_to_layer;
        let w = self.perspective.unwrap_or([0.0, 0.0, 1.0]);
        let shift =
            |row: [f32; 3], by: f32| std::array::from_fn(|index| row[index] - by * w[index]);
        let coverage = self.coverage.map(|coverage| Coverage {
            to_frame: coverage
                .to_frame
                .map(|[a, b, t]| [a, b, t + a * ox + b * oy]),
            ..coverage
        });
        Self {
            canvas_to_layer: [shift(x, ox), shift(y, oy)],
            coverage,
            ..*self
        }
    }
}

#[derive(Clone, Copy)]
enum Mask<'a> {
    Uniform(f32),
    Line([f32; 4], f32),
    Luma {
        matte: &'a Slot,
        ratio: f32,
        level: f32,
        dark: bool,
    },
}

#[derive(Clone, Copy, Default)]
struct View {
    zoom: f32,
    turn: f32,
    shift: [f32; 2],
}

impl View {
    fn values(self, weight: f32) -> [f32; 4] {
        [(-self.zoom).exp(), self.shift[0], self.shift[1], weight]
    }

    fn sampling(self, (width, height): (u32, u32)) -> Affine {
        let scale = f64::from(-self.zoom).exp();
        let (sine, cosine) = f64::from(self.turn).sin_cos();
        let (a, b, c, d) = (scale * cosine, -scale * sine, scale * sine, scale * cosine);
        let [cx, cy] = [width as f64 * 0.5, height as f64 * 0.5];
        let [sx, sy] = self.shift.map(f64::from);
        [
            [a, b, cx - sx - a * cx - b * cy],
            [c, d, cy - sy - c * cx - d * cy],
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextEdge {
    pub shown: f32,
    pub sharpness: f32,
    pub by_word: bool,
}

impl TextEdge {
    pub const ALL: Self = Self {
        shown: 1.0e9,
        sharpness: 1.0,
        by_word: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayerPass {
    Blur(f32),
    Reveal {
        direction: Direction,
        visible: f32,
        entering: bool,
        softness: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subsampling {
    LeftSited,
    Swscale,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Packing {
    Rgba8,
    Rgb48,
    Yuv {
        layout: PixelLayout,
        matrix: Option<&'static str>,
        subsampling: Subsampling,
    },
}

#[repr(C)]
#[derive(Debug, Default, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    grid: Grid,
    values: [[f32; 4]; 6],
    modes: [[u32; 4]; 2],
}

impl Params {
    fn new(size: (u32, u32)) -> Self {
        Self::grid(Grid::new(size))
    }

    fn grid(grid: Grid) -> Self {
        Self {
            grid,
            ..Default::default()
        }
    }

    fn with(mut self, index: usize, values: [f32; 4]) -> Self {
        self.values[index] = values;
        self
    }

    fn modes(mut self, index: usize, modes: [u32; 4]) -> Self {
        self.modes[index] = modes;
        self
    }
}

fn dispatch(
    enc: &mut ComputeEncoder,
    entry: &str,
    inputs: &[&wgpu::TextureView],
    mut params: Params,
    format: wgpu::TextureFormat,
) -> Tex {
    let size = (params.grid.dst[0], params.grid.dst[1]);
    let out = enc.texture("Video Compose", size, format);
    params.grid.flags = (format == SCRATCH_FORMAT) as u32;
    let target = match format {
        SCRATCH_FORMAT => Out::F32(&out.view),
        _ => Out::F16(&out.view),
    };
    enc.run(
        Group::VideoCompose,
        entry,
        &params,
        size,
        inputs,
        target,
        Bind::default(),
    );
    out
}

fn pass(
    enc: &mut ComputeEncoder,
    entry: &str,
    inputs: &[&wgpu::TextureView],
    params: Params,
) -> Tex {
    dispatch(enc, entry, inputs, params, IMAGE_FORMAT)
}

fn scratch(
    enc: &mut ComputeEncoder,
    entry: &str,
    inputs: &[&wgpu::TextureView],
    params: Params,
) -> Tex {
    dispatch(enc, entry, inputs, params, SCRATCH_FORMAT)
}

fn smooth(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

pub fn fill(enc: &mut ComputeEncoder, size: (u32, u32), rgba: [f32; 4]) -> Tex {
    let [r, g, b, a] = rgba;
    pass(
        enc,
        "vc_fill",
        &[],
        Params::new(size).with(0, [r * a, g * a, b * a, a]),
    )
}

pub fn composite(
    enc: &mut ComputeEncoder,
    canvas: &Slot,
    layer: &Slot,
    placement: &Placement,
) -> Tex {
    if let Some(perspective) = placement.perspective {
        return pinned_composite(enc, canvas, layer, placement, perspective);
    }
    let [x, y] = placement.canvas_to_layer;
    let reach = |a: f32, b: f32| 1.0 / a.hypot(b).max(1e-6);
    let taps = |a: f32, b: f32| a.hypot(b).ceil().clamp(1.0, MAX_LAYER_TAPS) as u32;
    pass(
        enc,
        "vc_composite",
        &[&canvas.view, &layer.view],
        Params::new(canvas.size)
            .with(0, [x[0], x[1], x[2], placement.opacity.clamp(0.0, 1.0)])
            .with(1, [y[0], y[1], y[2], 0.0])
            .with(2, [reach(x[0], x[1]), reach(y[0], y[1]), 0.0, 0.0])
            .modes(
                0,
                [
                    placement.blend as u32,
                    taps(x[0], y[0]),
                    taps(x[1], y[1]),
                    0,
                ],
            ),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MatteSource {
    Alpha,
    Luma([f32; 3]),
}

pub struct Matte<'a> {
    pub shape: &'a Slot,
    pub source: MatteSource,
    pub invert: bool,
}

pub fn matte(
    enc: &mut ComputeEncoder,
    canvas: &Slot,
    layer: &Slot,
    matte: Matte,
    blend: BlendMode,
) -> Tex {
    let (luma, [r, g, b]) = match matte.source {
        MatteSource::Alpha => (0, [0.0; 3]),
        MatteSource::Luma(weights) => (1, weights),
    };
    pass(
        enc,
        "vc_matte",
        &[&canvas.view, &layer.view, &matte.shape.view],
        Params::new(canvas.size)
            .with(0, [r, g, b, 0.0])
            .modes(0, [blend as u32, luma, matte.invert as u32, 0]),
    )
}

fn project(m: &Projective, [x, y]: [f64; 2]) -> Option<([f64; 2], f64)> {
    let depth = m[2][0] * x + m[2][1] * y + m[2][2];
    (depth.abs() > MIN_DEPTH).then(|| {
        (
            [
                (m[0][0] * x + m[0][1] * y + m[0][2]) / depth,
                (m[1][0] * x + m[1][1] * y + m[1][2]) / depth,
            ],
            depth,
        )
    })
}

fn inverse(m: &Projective) -> Option<Projective> {
    let cofactor = |row: usize, column: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((column + 1) % 3, (column + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let determinant: f64 = (0..3)
        .map(|column| m[0][column] * cofactor(0, column))
        .sum();
    (determinant.abs() > MIN_DEPTH * MIN_DEPTH).then(|| {
        std::array::from_fn(|row| std::array::from_fn(|column| cofactor(column, row) / determinant))
    })
}

fn linear_at(m: &Projective, point: [f64; 2]) -> Option<Affine> {
    let ([lx, ly], depth) = project(m, point)?;
    let derivative = |row: usize, axis: usize, at: f64| (m[row][axis] - at * m[2][axis]) / depth;
    let jacobian = [
        [derivative(0, 0, lx), derivative(0, 1, lx)],
        [derivative(1, 0, ly), derivative(1, 1, ly)],
    ];
    Some(std::array::from_fn(|row| {
        let [a, b] = jacobian[row];
        [a, b, [lx, ly][row] - a * point[0] - b * point[1]]
    }))
}

fn affine(placement: &Placement) -> Affine {
    placement.canvas_to_layer.map(|row| row.map(f64::from))
}

fn affine_near(placement: &Placement, layer: (u32, u32)) -> Affine {
    if placement.perspective.is_none() {
        return affine(placement);
    }
    let matrix = placement.matrix();
    inverse(&matrix)
        .and_then(|to_canvas| project(&to_canvas, [layer.0 as f64 * 0.5, layer.1 as f64 * 0.5]))
        .and_then(|(centre, _)| linear_at(&matrix, centre))
        .unwrap_or_else(|| affine(placement))
}

fn footprint(m: &Projective, point: [f64; 2]) -> Option<f64> {
    let [[a, b, _], [c, d, _]] = linear_at(m, point)?;
    Some(a.hypot(c).max(b.hypot(d)))
}

fn pinned_composite(
    enc: &mut ComputeEncoder,
    canvas: &Slot,
    layer: &Slot,
    placement: &Placement,
    perspective: [f32; 3],
) -> Tex {
    let matrix = placement.matrix();
    let (width, height) = (layer.size.0 as f64, layer.size.1 as f64);
    let least = inverse(&matrix)
        .and_then(|to_canvas| {
            [
                [0.5, 0.5],
                [width - 0.5, 0.5],
                [width - 0.5, height - 0.5],
                [0.5, height - 0.5],
                [width * 0.5, height * 0.5],
            ]
            .into_iter()
            .filter_map(|point| project(&to_canvas, point).filter(|(_, depth)| *depth > 0.0))
            .filter_map(|(at, _)| footprint(&matrix, at))
            .reduce(f64::min)
        })
        .unwrap_or(1.0);
    let mut reduced: Option<Tex> = None;
    let mut factor = 1u32;
    while least / factor as f64 > MAX_PIN_TAPS as f64 {
        let input = reduced.as_deref().unwrap_or(layer);
        if input.size.0.min(input.size.1) < 2 {
            break;
        }
        let size = (input.size.0.div_ceil(2), input.size.1.div_ceil(2));
        reduced = Some(scratch(
            enc,
            "vc_half",
            &[&input.view],
            Params::grid(Grid::new(size).with_src(input.size)),
        ));
        factor *= 2;
    }
    let source = reduced.as_deref().unwrap_or(layer);
    let scale = 1.0 / factor as f32;
    let [x, y] = placement
        .canvas_to_layer
        .map(|row| row.map(|value| value * scale));
    let [wx, wy, wz] = perspective;
    let Coverage { bounds, to_frame } = placement.coverage.unwrap_or(Coverage {
        bounds: [0.0, 0.0, width as f32, height as f32],
        to_frame: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
    });
    let [left, top, right, bottom] = bounds.map(|value| value * scale);
    let [row_x, row_y] = to_frame.map(|[a, b, t]| [a, b, t * scale, 0.0]);
    pass(
        enc,
        "vc_pin",
        &[&canvas.view, &source.view],
        Params::new(canvas.size)
            .with(0, [x[0], x[1], x[2], placement.opacity.clamp(0.0, 1.0)])
            .with(1, [y[0], y[1], y[2], 0.0])
            .with(2, [wx, wy, wz, 0.0])
            .with(3, [left, top, right, bottom])
            .with(4, row_x)
            .with(5, row_y)
            .modes(0, [placement.blend as u32, MAX_PIN_TAPS, 0, 0]),
    )
}

fn apply(m: &Affine, [x, y]: [f64; 2]) -> [f64; 2] {
    [
        m[0][0] * x + m[0][1] * y + m[0][2],
        m[1][0] * x + m[1][1] * y + m[1][2],
    ]
}

fn invert(m: &Affine) -> Affine {
    let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    let (a, b, c, d) = (m[1][1] / det, -m[0][1] / det, -m[1][0] / det, m[0][0] / det);
    [
        [a, b, -(a * m[0][2] + b * m[1][2])],
        [c, d, -(c * m[0][2] + d * m[1][2])],
    ]
}

fn chain(first: &Affine, second: &Affine) -> Affine {
    let row = |r: [f64; 3]| {
        [
            r[0] * first[0][0] + r[1] * first[1][0],
            r[0] * first[0][1] + r[1] * first[1][1],
            r[0] * first[0][2] + r[1] * first[1][2] + r[2],
        ]
    };
    [row(second[0]), row(second[1])]
}

fn corners([x0, y0, x1, y1]: Rect) -> [[f64; 2]; 4] {
    [[x0, y0], [x1, y0], [x0, y1], [x1, y1]]
}

fn bounds(points: [[f64; 2]; 4]) -> Rect {
    points.iter().fold(
        [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
        |[x0, y0, x1, y1], [x, y]| [x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y)],
    )
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let rect = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (rect[2] > rect[0] && rect[3] > rect[1]).then_some(rect)
}

fn grow([x0, y0, x1, y1]: Rect, [bx, by]: [f64; 2]) -> Rect {
    [x0 - bx, y0 - by, x1 + bx, y1 + by]
}

fn complex_mul(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

struct LayerFlow {
    flow: Flow,
    origin: [i64; 2],
    size: (u32, u32),
}

fn travel(motion: &Affine, to_canvas: &Affine, rect: Rect) -> (f64, f64, [f64; 2]) {
    let (mut reach, mut seen, mut spread) = (0.0f64, 0.0f64, [0.0f64; 2]);
    for p in corners(rect) {
        let moved = apply(motion, p);
        let delta = [moved[0] - p[0], moved[1] - p[1]];
        reach = reach.max(delta[0].hypot(delta[1]));
        spread = [spread[0].max(delta[0].abs()), spread[1].max(delta[1].abs())];
        seen = seen.max(
            (to_canvas[0][0] * delta[0] + to_canvas[0][1] * delta[1])
                .hypot(to_canvas[1][0] * delta[0] + to_canvas[1][1] * delta[1]),
        );
    }
    (reach, seen, spread)
}

fn similarity(motion: &Affine, [ox, oy]: [f64; 2], reach: f64) -> Flow {
    let [[a, b, e], [c, d, f]] = *motion;
    let shift = [a * ox + b * oy + e - ox, c * ox + d * oy + f - oy];
    let (cosine, sine) = ((a + d) * 0.5, (c - b) * 0.5);
    let lambda = [cosine.hypot(sine).ln(), sine.atan2(cosine)];
    let norm = lambda[0] * lambda[0] + lambda[1] * lambda[1];
    let factor = if norm < SERIES_LIMIT {
        let square = complex_mul(lambda, lambda);
        [
            1.0 - lambda[0] * 0.5 + square[0] / 12.0,
            -lambda[1] * 0.5 + square[1] / 12.0,
        ]
    } else {
        let grown = lambda[0].exp();
        let g = [grown * lambda[1].cos() - 1.0, grown * lambda[1].sin()];
        let scale = g[0] * g[0] + g[1] * g[1];
        [
            (lambda[0] * g[0] + lambda[1] * g[1]) / scale,
            (lambda[1] * g[0] - lambda[0] * g[1]) / scale,
        ]
    };
    let drift = complex_mul(shift, factor);
    Flow {
        zoom: lambda[0] as f32,
        turn: lambda[1] as f32,
        drift: [drift[0] as f32, drift[1] as f32],
        reach: reach.max(1.0) as f32,
    }
}

fn layer_flow(
    canvas: (u32, u32),
    layer: (u32, u32),
    [open, centre, close]: [&Placement; 3],
    limit: u32,
) -> Option<LayerFlow> {
    let centre = affine_near(centre, layer);
    let motion = chain(
        &invert(&affine_near(open, layer)),
        &affine_near(close, layer),
    );
    let extent = [0.0, 0.0, layer.0 as f64, layer.1 as f64];
    let view =
        bounds(corners([0.0, 0.0, canvas.0 as f64, canvas.1 as f64]).map(|p| apply(&centre, p)));
    let (reach, seen, spread) = travel(
        &motion,
        &invert(&centre),
        intersect(view, extent).unwrap_or(extent),
    );
    if !seen.is_finite() || seen < STILL_REACH {
        return None;
    }
    let margin = spread.map(|along| (BLUR_MARGIN * along).ceil() + 2.0);
    let region = intersect(grow(view, margin), grow(extent, margin))?;
    let origin = [region[0].floor() as i64, region[1].floor() as i64];
    let size = |from: i64, to: f64| {
        ((to.ceil() as i64 - from).clamp(1, limit as i64) as u32)
            .next_multiple_of(WINDOW_STEP)
            .min(limit)
    };
    Some(LayerFlow {
        flow: similarity(&motion, origin.map(|value| value as f64), reach),
        origin,
        size: (size(origin[0], region[2]), size(origin[1], region[3])),
    })
}

pub fn blurred_composite(
    enc: &mut ComputeEncoder,
    blurs: &MotionBlurPipelines,
    canvas: &Slot,
    layer: &Slot,
    [open, placement, close]: [Placement; 3],
) -> Tex {
    let limit = enc.device.limits().max_texture_dimension_2d;
    let Some(LayerFlow { flow, origin, size }) =
        layer_flow(canvas.size, layer.size, [&open, &placement, &close], limit)
    else {
        return composite(enc, canvas, layer, &placement);
    };
    let origin = origin.map(|value| value as f32);
    let window = window(enc, layer, origin, size);
    let blurred = streak(enc, blurs, window, flow);
    composite(enc, canvas, &blurred, &placement.shifted(origin))
}

fn window(enc: &mut ComputeEncoder, src: &Slot, [ox, oy]: [f32; 2], size: (u32, u32)) -> Tex {
    pass(
        enc,
        "vc_window",
        &[&src.view],
        Params::new(size).with(0, [ox, oy, 0.0, 0.0]),
    )
}

fn streak(enc: &mut ComputeEncoder, blurs: &MotionBlurPipelines, window: Tex, flow: Flow) -> Tex {
    let size = window.size;
    let spare = enc.texture("Video Motion Blur", size, IMAGE_FORMAT);
    let result = motion_blur::flow_blur(
        blurs,
        enc.device,
        &mut enc.encoder,
        flow,
        [&window.view, &spare.view],
        size,
    );
    if result == 0 { window } else { spare }
}

pub fn text_reveal(
    enc: &mut ComputeEncoder,
    glyphs: &Slot,
    units: &Slot,
    edges: [TextEdge; 2],
) -> Tex {
    let [entering, leaving] = edges;
    pass(
        enc,
        "vc_text_reveal",
        &[&glyphs.view, &units.view],
        Params::new(glyphs.size)
            .with(
                0,
                [
                    entering.shown,
                    entering.sharpness,
                    leaving.shown,
                    leaving.sharpness,
                ],
            )
            .modes(0, [entering.by_word as u32, leaving.by_word as u32, 0, 0]),
    )
}

pub fn text_highlight(
    enc: &mut ComputeEncoder,
    glyphs: &Slot,
    highlight: &Slot,
    units: &Slot,
    word: u32,
) -> Tex {
    pass(
        enc,
        "vc_text_highlight",
        &[&glyphs.view, &highlight.view, &units.view],
        Params::new(glyphs.size).modes(0, [word + 1, 0, 0, 0]),
    )
}

fn crossfade(
    enc: &mut ComputeEncoder,
    from: &Slot,
    to: &Slot,
    [outgoing, incoming]: [View; 2],
    mask: Mask,
    ([ox, oy], size): ([f32; 2], (u32, u32)),
) -> Tex {
    let (mode, weight, shape, feather, dark, matte) = match mask {
        Mask::Uniform(weight) => (0, weight, [0.0; 4], 1.0, false, from),
        Mask::Line(line, feather) => (1, 0.0, line, feather.max(1.0), false, from),
        Mask::Luma {
            matte,
            ratio,
            level,
            dark,
        } => (2, 0.0, [level, 0.0, ratio, 0.0], LUMA_SOFTNESS, dark, matte),
    };
    pass(
        enc,
        "vc_transition",
        &[&from.view, &to.view, &matte.view],
        Params::new(size)
            .with(0, outgoing.values(weight))
            .with(1, incoming.values(0.0))
            .with(2, shape)
            .with(3, [outgoing.turn, incoming.turn, feather, 0.0])
            .with(4, [ox, oy, 0.0, 0.0])
            .modes(0, [mode, dark as u32, 0, 0]),
    )
}

fn moving(
    enc: &mut ComputeEncoder,
    blurs: &MotionBlurPipelines,
    [from, to]: [&Slot; 2],
    mask: Mask,
    camera: impl Fn(f32) -> [View; 2],
    [progress, exposure]: [f32; 2],
) -> Tex {
    let size = from.size;
    let lead = matches!(mask, Mask::Uniform(weight) if weight >= 0.5) as usize;
    let motion = chain(
        &camera(progress - exposure * 0.5)[lead].sampling(size),
        &invert(&camera(progress + exposure * 0.5)[lead].sampling(size)),
    );
    let (reach, _, spread) = travel(&motion, &IDENTITY, [0.0, 0.0, size.0 as f64, size.1 as f64]);
    if !reach.is_finite() || reach < STILL_REACH {
        return crossfade(enc, from, to, camera(progress), mask, ([0.0; 2], size));
    }
    let limit = enc.device.limits().max_texture_dimension_2d;
    let margin = |along: f64, extent: u32| {
        ((BLUR_MARGIN * along).ceil() as u32 + 2)
            .next_multiple_of(MARGIN_STEP)
            .min(limit.saturating_sub(extent) / 2)
    };
    let [mx, my] = [margin(spread[0], size.0), margin(spread[1], size.1)];
    let origin = [-(mx as f32), -(my as f32)];
    let mixed = crossfade(
        enc,
        from,
        to,
        camera(progress),
        mask,
        (origin, (size.0 + 2 * mx, size.1 + 2 * my)),
    );
    let flow = similarity(&motion, origin.map(f64::from), reach);
    let blurred = streak(enc, blurs, mixed, flow);
    crop(enc, &blurred, (mx, my), size)
}

fn rush(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - 4.0 * (1.0 - x).powi(3)
    }
}

fn cut(progress: f32, overlap: f32) -> f32 {
    smooth(((progress - 0.5) / overlap + 0.5).clamp(0.0, 1.0))
}

fn bell(progress: f32, [rise, fall]: [f32; 2]) -> f32 {
    let width = if progress < 0.5 { rise } else { fall };
    (-((progress - 0.5) / width).powi(2)).exp()
}

fn line(direction: Direction, (width, height): (u32, u32)) -> ([f32; 2], f32, f32) {
    let [x, y] = direction.axis();
    let extent = if y == 0.0 {
        width as f32
    } else {
        height as f32
    };
    ([x, y], extent, if x + y < 0.0 { extent } else { 0.0 })
}

pub fn dissolve(enc: &mut ComputeEncoder, from: &Slot, to: &Slot, progress: f32) -> Tex {
    crossfade(
        enc,
        from,
        to,
        [View::default(); 2],
        Mask::Uniform(progress.clamp(0.0, 1.0)),
        ([0.0; 2], from.size),
    )
}

pub fn transition(
    enc: &mut ComputeEncoder,
    blurs: &MotionBlurPipelines,
    from: &Slot,
    to: &Slot,
    transition: Transition,
    progress: f32,
    scale: f32,
) -> Tex {
    let progress = progress.clamp(0.0, 1.0);
    let direction = transition.direction.unwrap_or_default();
    let duration = (seconds(transition.duration) as f32).max(MIN_SECONDS);
    let timing = [progress, (SHUTTER / duration).min(MAX_EXPOSURE)];
    let size = from.size;
    match transition.kind {
        TransitionKind::Dissolve => dissolve(enc, from, to, progress),
        TransitionKind::DipToBlack => {
            let (src, amount) = if progress < 0.5 {
                (from, progress * 2.0)
            } else {
                (to, 2.0 - progress * 2.0)
            };
            wash(enc, src, [0.0; 3], smooth(amount), 1.0)
        }
        TransitionKind::Flash => flash(enc, from, to, progress, scale),
        TransitionKind::Wipe => {
            let ([x, y], extent, origin) = line(direction, size);
            let feather = WIPE_FEATHER * extent;
            let edge = smooth(progress) * (extent + feather) - feather * 0.5;
            let mask = Mask::Line([x, y, origin, edge], feather);
            crossfade(enc, from, to, [View::default(); 2], mask, ([0.0; 2], size))
        }
        TransitionKind::Push => {
            let ([x, y], extent, origin) = line(direction, size);
            let camera = |p: f32| {
                let travel = rush(p) * extent;
                let view = |distance: f32| View {
                    shift: [x * distance, y * distance],
                    ..View::default()
                };
                [view(travel), view(travel - extent)]
            };
            let mask = Mask::Line([x, y, origin, rush(progress) * extent], 1.0);
            moving(enc, blurs, [from, to], mask, camera, timing)
        }
        TransitionKind::ZoomBlur => {
            let camera = |p: f32| {
                let eased = rush(p);
                let [outgoing, incoming] = if direction == Direction::Down {
                    [-eased * eased, 1.0 - eased]
                } else {
                    [eased, -(1.0 - eased).powi(2)]
                };
                [outgoing, incoming].map(|travel| View {
                    zoom: 2.0 * ZOOM_DEPTH * travel,
                    ..View::default()
                })
            };
            let mask = Mask::Uniform(cut(progress, CUT_OVERLAP));
            moving(enc, blurs, [from, to], mask, camera, timing)
        }
        TransitionKind::Spin => {
            let angle = if direction == Direction::Right {
                -SPIN_ANGLE
            } else {
                SPIN_ANGLE
            };
            let camera = |p: f32| {
                let eased = rush(p);
                let zoom = SPIN_ZOOM * (std::f32::consts::PI * p.clamp(0.0, 1.0)).sin().powi(2);
                [eased * eased, -(1.0 - eased).powi(2)].map(|travel| View {
                    zoom,
                    turn: 2.0 * angle * travel,
                    ..View::default()
                })
            };
            let mask = Mask::Uniform(cut(progress, CUT_OVERLAP));
            moving(enc, blurs, [from, to], mask, camera, timing)
        }
        TransitionKind::Shake => {
            let reach = SHAKE_SHIFT * size.1 as f32;
            let camera = |p: f32| {
                let s = 2.0 * p.clamp(0.0, 1.0) - 1.0;
                let swell = if s < 0.0 {
                    (1.0 + s).powi(4)
                } else {
                    (1.0 - s).powi(3)
                };
                let wave = |rate: f32, phase: f32| {
                    (std::f32::consts::TAU * SHAKE_WAVES * rate * s + phase).sin() * swell
                };
                let view = View {
                    zoom: SHAKE_ZOOM * swell,
                    turn: SHAKE_TURN * wave(0.7, 0.4),
                    shift: [reach * wave(1.0, 1.3), reach * wave(1.3, 2.1)],
                };
                [view, view]
            };
            let mask = Mask::Uniform(cut(progress, SHAKE_OVERLAP));
            moving(enc, blurs, [from, to], mask, camera, timing)
        }
        TransitionKind::Glitch => glitch(enc, from, to, progress, duration),
        TransitionKind::LumaFade => {
            let (matte, ratio) = gaussian(enc, from, LUMA_SIGMA * scale);
            let level = 1.0 + LUMA_SOFTNESS - (1.0 + 2.0 * LUMA_SOFTNESS) * smooth(progress);
            let mask = Mask::Luma {
                matte: &matte,
                ratio,
                level,
                dark: direction == Direction::Down,
            };
            crossfade(enc, from, to, [View::default(); 2], mask, ([0.0; 2], size))
        }
    }
}

fn flash(enc: &mut ComputeEncoder, from: &Slot, to: &Slot, progress: f32, scale: f32) -> Tex {
    let mixed = dissolve(enc, from, to, cut(progress, FLASH_OVERLAP));
    let burst = bell(progress, [FLASH_RISE, FLASH_FALL]);
    if burst < FLASH_FLOOR {
        return mixed;
    }
    let exposed = wash(
        enc,
        &mixed,
        [1.0; 3],
        burst.powi(6),
        (FLASH_STOPS * burst).exp2(),
    );
    let (glow, ratio) = gaussian(enc, &exposed, FLASH_SIGMA * scale);
    blur_mix(
        enc,
        &exposed,
        &glow,
        ratio,
        [1.0, FLASH_GLOW * burst, 1.0, 0.0],
    )
}

fn glitch(enc: &mut ComputeEncoder, from: &Slot, to: &Slot, progress: f32, duration: f32) -> Tex {
    let strength = bell(progress, [GLITCH_WIDTH; 2]);
    if strength < FLASH_FLOOR {
        return dissolve(enc, from, to, (progress >= 0.5) as u32 as f32);
    }
    let (width, height) = (from.size.0 as f32, from.size.1 as f32);
    let seed = (progress * duration * GLITCH_RATE).floor() as u32;
    pass(
        enc,
        "vc_glitch",
        &[&from.view, &to.view],
        Params::new(from.size)
            .with(
                0,
                [
                    strength,
                    progress,
                    GLITCH_SPLIT * width * strength,
                    GLITCH_SHIFT * width * strength,
                ],
            )
            .with(
                1,
                [
                    height / GLITCH_BLOCKS,
                    height / GLITCH_LINES,
                    GLITCH_NOISE * strength,
                    0.0,
                ],
            )
            .with(
                2,
                [
                    GLITCH_BLOCK_ODDS * strength,
                    GLITCH_LINE_ODDS * strength,
                    GLITCH_SWAP * strength,
                    GLITCH_JITTER,
                ],
            )
            .modes(0, [seed, 0, 0, 0]),
    )
}

fn wash(enc: &mut ComputeEncoder, src: &Slot, color: [f32; 3], amount: f32, gain: f32) -> Tex {
    let [r, g, b] = color;
    pass(
        enc,
        "vc_wash",
        &[&src.view],
        Params::new(src.size)
            .with(0, [r, g, b, amount.clamp(0.0, 1.0)])
            .with(1, [gain, 0.0, 0.0, 0.0]),
    )
}

fn gaussian(enc: &mut ComputeEncoder, src: &Slot, sigma: f32) -> (Tex, f32) {
    let mut reduced: Option<Tex> = None;
    let mut factor = 1u32;
    while sigma >= MIN_REDUCED_SIGMA * (factor * 2) as f32
        && src.size.0.min(src.size.1) >= factor * 2
    {
        let input = reduced.as_deref().unwrap_or(src);
        let size = (input.size.0.div_ceil(2), input.size.1.div_ceil(2));
        let half = scratch(
            enc,
            "vc_half",
            &[&input.view],
            Params::grid(Grid::new(size).with_src(input.size)),
        );
        reduced = Some(half);
        factor *= 2;
    }
    let factor = factor as f32;
    let variance = if factor > 1.0 {
        (sigma * sigma - (factor * factor - 1.0) / 4.0) / (factor * factor) - 1.0 / 6.0
    } else {
        sigma * sigma
    };
    let reduced_sigma = variance.max(1e-4).sqrt();
    let radius = (3.0 * reduced_sigma).ceil() as u32;
    let input = reduced.as_deref().unwrap_or(src);
    let params = |vertical: u32| {
        Params::new(input.size)
            .with(0, [-0.5 / (reduced_sigma * reduced_sigma), 0.0, 0.0, 0.0])
            .modes(0, [vertical, radius, 0, 0])
    };
    let format = if factor > 1.0 {
        SCRATCH_FORMAT
    } else {
        IMAGE_FORMAT
    };
    let horizontal = dispatch(enc, "vc_gauss", &[&input.view], params(0), format);
    let vertical = dispatch(enc, "vc_gauss", &[&horizontal.view], params(1), format);
    (vertical, 1.0 / factor)
}

fn blur_mix(
    enc: &mut ComputeEncoder,
    src: &Slot,
    blurred: &Slot,
    ratio: f32,
    weights: [f32; 4],
) -> Tex {
    pass(
        enc,
        "vc_blur_mix",
        &[&src.view, &blurred.view],
        Params::new(src.size)
            .with(0, [ratio, 0.0, 0.0, 0.0])
            .with(1, weights),
    )
}

fn blur(enc: &mut ComputeEncoder, src: &Slot, sigma: f32) -> Tex {
    let (blurred, ratio) = gaussian(enc, src, sigma);
    blur_mix(enc, src, &blurred, ratio, [0.0, 1.0, 0.0, 1.0])
}

pub fn backdrop(enc: &mut ComputeEncoder, canvas: (u32, u32), layer: &Slot) -> Tex {
    let sigma = BACKDROP_SIGMA * layer.size.0.max(layer.size.1) as f32;
    let (blurred, _) = gaussian(enc, layer, sigma);
    let dimmed = wash(enc, &blurred, [0.0; 3], BACKDROP_DIM, 1.0);
    let clear = fill(enc, canvas, [0.0; 4]);
    composite(enc, &clear, &dimmed, &Placement::cover(canvas, dimmed.size))
}

pub fn fit_window(canvas: (u32, u32), layer: (u32, u32), base_scale: f32) -> Rect {
    let whole = [0.0, 0.0, layer.0 as f64, layer.1 as f64];
    let per_canvas = 1.0 / f64::from(base_scale).max(1e-6);
    let margin = per_canvas + 1.0;
    let half = [
        canvas.0 as f64 * per_canvas * 0.5 + margin,
        canvas.1 as f64 * per_canvas * 0.5 + margin,
    ];
    let centre = [whole[2] * 0.5, whole[3] * 0.5];
    let framed = [
        centre[0] - half[0],
        centre[1] - half[1],
        centre[0] + half[0],
        centre[1] + half[1],
    ];
    intersect(whole, framed).unwrap_or(whole)
}

pub fn round(enc: &mut ComputeEncoder, src: &Slot, radius: f32, window: Rect) -> Option<Tex> {
    let [x0, y0, x1, y1] = window.map(|value| value as f32);
    let pixels = radius.clamp(0.0, 1.0) * 0.5 * (x1 - x0).min(y1 - y0);
    (pixels > 0.0).then(|| {
        pass(
            enc,
            "vc_round",
            &[&src.view],
            Params::new(src.size)
                .with(0, [x0, y0, x1, y1])
                .with(1, [pixels, 0.0, 0.0, 0.0]),
        )
    })
}

pub fn layer_pass(
    enc: &mut ComputeEncoder,
    src: &Slot,
    layer: LayerPass,
    scale: f32,
) -> Option<Tex> {
    match layer {
        LayerPass::Blur(amount) => {
            let sigma = amount * scale;
            (sigma >= 0.5).then(|| blur(enc, src, sigma))
        }
        LayerPass::Reveal {
            direction,
            visible,
            entering,
            softness,
        } => Some(pass(
            enc,
            "vc_reveal",
            &[&src.view],
            Params::new(src.size)
                .with(
                    0,
                    [
                        visible.clamp(0.0, 1.0),
                        softness.clamp(0.001, 1.0),
                        0.0,
                        0.0,
                    ],
                )
                .modes(0, [direction as u32, entering as u32, 0, 0]),
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorKey {
    pub hue: f32,
    pub tolerance: f32,
    pub softness: f32,
    pub spill: f32,
}

fn hue_rgb(hue: f32) -> [f32; 3] {
    let channel = |n: f32| {
        let k = (n + hue / 60.0) % 6.0;
        1.0 - k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [channel(5.0), channel(3.0), channel(1.0)]
}

pub fn crop(enc: &mut ComputeEncoder, layer: &Slot, origin: (u32, u32), size: (u32, u32)) -> Tex {
    let out = enc.texture("Video Cell", size, layer.texture.format());
    enc.encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &layer.texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: origin.0,
                y: origin.1,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &out.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    out
}

pub fn cutout(
    enc: &mut ComputeEncoder,
    layer: &wgpu::TextureView,
    size: (u32, u32),
    masks: &wgpu::TextureView,
    key: Option<ColorKey>,
) -> Tex {
    let params = Params::new(size);
    let params = match key {
        Some(key) => {
            let (sin, cos) = key.hue.to_radians().sin_cos();
            let [r, g, b] = hue_rgb(key.hue);
            let along = (r - 0.5 * (g + b)) * cos + SQRT3_HALF * (g - b) * sin;
            let threshold = 1.0 - key.tolerance;
            let spill = 2.0 * key.spill;
            params
                .with(0, [cos, sin, threshold - key.softness, threshold])
                .with(1, [r / along, g / along, b / along, spill.min(1.0)])
                .with(2, [(2.0 - spill).clamp(0.0, 1.0), 0.0, 0.0, 0.0])
                .modes(0, [1, 0, 0, 0])
        }
        None => params,
    };
    pass(enc, "vc_cutout", &[layer, masks], params)
}

pub fn premultiply(
    enc: &mut ComputeEncoder,
    straight: &wgpu::TextureView,
    size: (u32, u32),
) -> Tex {
    pass(enc, "vc_premultiply", &[straight], Params::new(size))
}

pub fn upload_rgba8(
    context: &GpuContext,
    size: (u32, u32),
    straight_rgba: &[u8],
) -> Result<Slot, String> {
    if size.0 == 0 || size.1 == 0 || straight_rgba.len() != size.0 as usize * size.1 as usize * 4 {
        return Err(format!(
            "Overlay of {}x{} does not match {} bytes",
            size.0,
            size.1,
            straight_rgba.len()
        ));
    }
    let texture = context.device.create_texture_with_data(
        &context.queue,
        &wgpu::TextureDescriptor {
            label: Some("Video Overlay"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::MipMajor,
        straight_rgba,
    );
    let view = texture.create_view(&Default::default());
    compute::encode(context, |enc| premultiply(enc, &view, size).detach())
}

pub struct PackedFrame {
    readback: wgpu::Buffer,
    submission: Option<wgpu::SubmissionIndex>,
    mapped: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    length: usize,
}

impl PackedFrame {
    pub fn read(self, context: &GpuContext) -> Result<Vec<u8>, String> {
        context
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: self.submission,
                timeout: Some(std::time::Duration::from_secs(60)),
            })
            .map_err(|e| format!("Failed while polling packed frame: {}", e))?;
        self.mapped
            .recv()
            .map_err(|e| format!("Failed receiving packed frame: {}", e))?
            .map_err(|e| e.to_string())?;
        let bytes = self
            .readback
            .slice(..)
            .get_mapped_range()
            .map_err(|e| format!("Failed mapping packed frame: {}", e))?[..self.length]
            .to_vec();
        self.readback.unmap();
        Ok(bytes)
    }
}

pub fn pack(context: &GpuContext, canvas: &Slot, packing: Packing) -> Result<Vec<u8>, String> {
    pack_frame(context, canvas, packing)?.read(context)
}

pub fn pack_frame(
    context: &GpuContext,
    canvas: &Slot,
    packing: Packing,
) -> Result<PackedFrame, String> {
    let (width, height) = canvas.size;
    let pixels = width as u64 * height as u64;
    let (kind, bits, chroma_rows, shift, matrix, swscale) = match packing {
        Packing::Rgba8 => (PACK_RGBA8, 8, 0, 0, None, false),
        Packing::Rgb48 => (PACK_RGB48, 16, 0, 0, None, false),
        Packing::Yuv {
            layout,
            matrix,
            subsampling,
        } => (
            if layout.interleaved {
                PACK_YUV_INTERLEAVED
            } else {
                PACK_YUV_PLANAR
            },
            layout.sample_bytes() as u64 * 8,
            1 << layout.chroma_shift.1,
            layout.sample_shift(),
            matrix,
            subsampling == Subsampling::Swscale,
        ),
    };
    let chroma = match chroma_rows {
        0 => (0, 0),
        rows => (width.div_ceil(2), height.div_ceil(rows)),
    };
    let samples = match kind {
        0 => pixels * 4,
        1 => pixels * 3,
        _ => pixels + 2 * chroma.0 as u64 * chroma.1 as u64,
    };
    let per_word = 32 / bits;
    let words = samples.div_ceil(per_word);
    if samples > u32::MAX as u64 || words * 4 > context.limits.max_buffer_size {
        return Err(format!(
            "Frame of {}x{} is too large to pack",
            width, height
        ));
    }

    let (kr, kb) = luma_weights(matrix);
    let step = if bits == 16 { 4.0 } else { 1.0 };
    let range = if swscale { step * 256.0 / 255.0 } else { step };
    let params = Params::grid(Grid::new((PACK_ROW_WORDS, 0)).with_src(canvas.size))
        .with(0, [kr, 1.0 - kr - kb, kb, 255.0 * step + step - 1.0])
        .with(1, [16.0 * step, 219.0 * range, 128.0 * step, 224.0 * range])
        .with(2, [0.5 / (1.0 - kb), 0.5 / (1.0 - kr), 0.0, 0.0])
        .with(3, [shift as f32, if swscale { 1.0 } else { 0.0 }, 0.0, 0.0])
        .modes(0, [kind, per_word as u32, chroma.0, chroma.1]);

    let readback = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Packed Frame Readback"),
        size: words * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let row = PACK_ROW_WORDS as u64;
    let chunk = (context.limits.max_storage_buffer_binding_size / 4 / row * row).max(row);
    let ((), submission) = compute::encode_submitted(context, |enc| {
        for base in (0..words).step_by(chunk as usize) {
            let count = chunk.min(words - base);
            let rows = count.div_ceil(row) as u32;
            let output = enc.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Packed Frame"),
                size: count * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let mut params =
                params.modes(1, [base as u32, count as u32, samples as u32, chroma_rows]);
            params.grid.dst[1] = rows;
            enc.run(
                Group::VideoCompose,
                "vc_pack",
                &params,
                (PACK_ROW_WORDS, rows),
                &[&canvas.view],
                Out::None,
                Bind {
                    scratch: Some(&output),
                    ..Default::default()
                },
            );
            enc.encoder
                .copy_buffer_to_buffer(&output, 0, &readback, base * 4, count * 4);
        }
    })?;
    let (sender, mapped) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    Ok(PackedFrame {
        readback,
        submission,
        mapped,
        length: (samples * bits / 8) as usize,
    })
}
