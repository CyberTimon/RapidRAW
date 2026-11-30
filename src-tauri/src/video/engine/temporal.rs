use serde_json::Value;

use crate::render::adjustment_utils::is_tool_active;
use crate::render::gpu::compute::{self, ComputeEncoder, IMAGE_FORMAT, Out, Slot, Tex};
use crate::render::gpu::context::GpuContext;

use super::decode::{Neighbour, Window};
use super::flow::{self, FlowCache, Frame, Params, base_size};

pub const REACH: usize = 2;
const TOOL: &str = "noiseReduction";
const LUMA: &str = "lumaNoiseReduction";
const COLOR: &str = "colorNoiseReduction";
const ACTIVE: f32 = 0.001;
const LUMA_SIGMA: [f32; 3] = [0.002, 0.03, 1.3];
const COLOR_SIGMA: [f32; 2] = [0.012, 0.03];
const CHROMA_SIGMA: [f32; 2] = [0.03, 0.12];
const LUMA_TOLERANCE: f32 = 30.0;
const CHROMA_TOLERANCE: f32 = 9.0;
const MIX: f32 = 5.0;

fn amount(adj: &Value, key: &str) -> f32 {
    (adj[key].as_f64().unwrap_or(0.0) as f32 / 100.0).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Denoise {
    pub luma: f32,
    pub color: f32,
}

impl Denoise {
    pub fn of(adj: &Value) -> Option<Self> {
        let denoise = Self {
            luma: amount(adj, LUMA),
            color: amount(adj, COLOR),
        };
        (is_tool_active(adj, TOOL) && denoise.luma.max(denoise.color) > ACTIVE).then_some(denoise)
    }

    pub fn requested(adj: &Value) -> bool {
        is_tool_active(adj, TOOL)
            && [LUMA, COLOR]
                .iter()
                .any(|key| amount(adj, key) > ACTIVE || adj["animation"].get(*key).is_some())
    }

    fn sigma(&self) -> f32 {
        if self.luma > ACTIVE {
            let [floor, gain, power] = LUMA_SIGMA;
            floor + gain * self.luma.powf(power)
        } else {
            let [low, high] = COLOR_SIGMA;
            low + (high - low) * self.color.sqrt()
        }
    }

    fn chroma_sigma(&self) -> f32 {
        let [low, high] = CHROMA_SIGMA;
        low + (high - low) * self.color.sqrt()
    }

    fn mixes(&self) -> [f32; 2] {
        let luma = (self.luma * MIX).min(1.0);
        [luma, luma.max((self.color * MIX).min(1.0))]
    }
}

pub struct TemporalInput {
    pub key: String,
    pub window: Window,
    pub denoise: Denoise,
    pub full: (u32, u32),
}

impl TemporalInput {
    pub fn new(key: String, window: Window, denoise: Denoise, full: (u32, u32)) -> Option<Self> {
        (!window.previous.is_empty() || !window.next.is_empty()).then_some(Self {
            key,
            window,
            denoise,
            full,
        })
    }

    fn scale(&self, size: (u32, u32)) -> f32 {
        (size.0.max(size.1) as f32 / self.full.0.max(self.full.1).max(1) as f32).min(1.0)
    }

    pub fn keys(&self) -> Vec<u64> {
        let window = &self.window;
        window
            .previous
            .iter()
            .chain(&window.next)
            .map(|neighbour| neighbour.key)
            .chain([window.key])
            .collect()
    }

    pub fn sides(&self) -> (usize, usize) {
        (self.window.previous.len(), self.window.next.len())
    }

    pub fn spatial(&self) -> f32 {
        let (behind, ahead) = self.sides();
        1.0 / (1 + behind + ahead) as f32
    }
}

fn fields(
    enc: &mut ComputeEncoder,
    cache: &mut FlowCache,
    centre: Frame,
    side: &[Neighbour],
    backward: bool,
    joined: &mut Vec<Tex>,
) -> Vec<Slot> {
    let mut fields: Vec<Slot> = Vec::new();
    let mut from = centre;
    for neighbour in side {
        let step = match backward {
            true => cache.between(enc, neighbour.frame(), from).field,
            false => cache.between(enc, from, neighbour.frame()).field,
        };
        let field = match fields.last() {
            Some(near) => {
                let chained = flow::chain(enc, near, &step, backward);
                let field = (*chained).clone();
                joined.push(chained);
                field
            }
            None => step,
        };
        fields.push(field);
        from = neighbour.frame();
    }
    fields
}

pub fn render(
    context: &GpuContext,
    cache: &mut FlowCache,
    current: &Slot,
    input: &TemporalInput,
) -> Result<Slot, String> {
    let window = &input.window;
    cache.follow(window.stream, &input.keys());
    let result = compute::encode(context, |enc| {
        let centre = Frame {
            key: window.key,
            slot: current,
        };
        let mut joined = Vec::new();
        let behind = fields(enc, cache, centre, &window.previous, true, &mut joined);
        let ahead = fields(enc, cache, centre, &window.next, false, &mut joined);
        let mut pulls: Vec<(&Neighbour, &Slot, bool)> = Vec::new();
        for depth in 0..REACH {
            pulls.extend(
                window
                    .previous
                    .get(depth)
                    .zip(behind.get(depth))
                    .map(|(neighbour, field)| (neighbour, field, true)),
            );
            pulls.extend(
                window
                    .next
                    .get(depth)
                    .zip(ahead.get(depth))
                    .map(|(neighbour, field)| (neighbour, field, false)),
            );
        }
        let base = base_size(current.size);
        let denoise = input.denoise;
        let scale = input.scale(current.size);
        let luma = LUMA_TOLERANCE * denoise.sigma().powi(2) * scale;
        let chroma = CHROMA_TOLERANCE * denoise.chroma_sigma().powi(2) * scale;
        let [luma_mix, chroma_mix] = denoise.mixes();
        let values = [
            [
                current.size.0 as f32 / base.0 as f32,
                current.size.1 as f32 / base.1 as f32,
                1.0 / luma,
                luma / chroma,
            ],
            [luma_mix, chroma_mix, 0.0, 0.0],
        ];
        let side = |pull: Option<&(&Neighbour, &Slot, bool)>| {
            pull.map_or(0, |(_, _, backward)| 1 | ((*backward as u32) << 1))
        };
        let dummy = &current.view;
        let passes = pulls.len().div_ceil(2);
        let mut carried: Option<Tex> = None;
        for (index, chunk) in pulls.chunks(2).enumerate() {
            let [first, second] = [chunk.first(), chunk.get(1)];
            let output = enc.texture("Temporal Denoise", current.size, IMAGE_FORMAT);
            flow::run(
                enc,
                "fl_temporal",
                Params {
                    values,
                    modes: [
                        side(first),
                        side(second),
                        carried.is_some() as u32,
                        (index + 1 == passes) as u32,
                    ],
                    ..Params::new(current.size)
                },
                &[
                    &current.view,
                    first.map_or(dummy, |(neighbour, _, _)| &neighbour.slot.view),
                    first.map_or(dummy, |(_, field, _)| &field.view),
                    second.map_or(dummy, |(neighbour, _, _)| &neighbour.slot.view),
                    second.map_or(dummy, |(_, field, _)| &field.view),
                    carried.as_ref().map_or(dummy, |carried| &carried.view),
                ],
                Out::F16(&output.view),
            );
            carried = Some(output);
        }
        carried.map_or_else(|| current.clone(), Tex::detach)
    });
    if result.is_err() {
        *cache = FlowCache::default();
    }
    result
}
