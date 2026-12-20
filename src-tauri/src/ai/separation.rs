use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use ort::session::Session;
use ort::value::TensorRef;
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::ai::models::{ModelSession, load_session, prepared_session};

pub const VOICE_RATE: u32 = 48_000;
pub const STEMS_RATE: u32 = 44_100;
pub const STEM_SEGMENT: usize = 343_980;
pub const STEM_COUNT: usize = 4;

const DF_FFT: usize = 960;
const DF_HOP: usize = 480;
const DF_FREQS: usize = DF_FFT / 2 + 1;
const ERB_BANDS: usize = 32;
const DF_BINS: usize = 96;
const DF_ORDER: usize = 5;
const DF_LOOKAHEAD: usize = 2;
const CONV_LOOKAHEAD: usize = 2;
const MIN_ERB_FREQS: i32 = 2;
const NORM_ALPHA: f32 = 0.99;
const ERB_NORM_INIT: (f32, f32) = (-60.0, -90.0);
const UNIT_NORM_INIT: (f32, f32) = (0.001, 0.0001);
const BLOCK_FRAMES: usize = 3000;
const WARMUP_FRAMES: usize = 300;

const STEM_FFT: usize = 4096;
const STEM_HOP: usize = 1024;
const STEM_BINS: usize = STEM_FFT / 2;
const STEM_FRAMES: usize = 336;
const STEM_PAD: usize = STEM_HOP / 2 * 3;
const STEM_CELLS: usize = STEM_BINS * STEM_FRAMES;
const STD_EPSILON: f32 = 1e-5;
const ENVELOPE_FLOOR: f32 = 1e-11;

fn ramp((from, to): (f32, f32), count: usize) -> Vec<f32> {
    (0..count)
        .map(|index| from + index as f32 * (to - from) / (count - 1) as f32)
        .collect()
}

fn erb_widths() -> Vec<usize> {
    let to_erb = |hz: f32| 9.265 * (hz / (24.7 * 9.265)).ln_1p();
    let to_hz = |erb: f32| 24.7 * 9.265 * ((erb / 9.265).exp() - 1.0);
    let bin_width = VOICE_RATE as f32 / DF_FFT as f32;
    let (low, high) = (to_erb(0.0), to_erb(VOICE_RATE as f32 / 2.0));
    let step = (high - low) / ERB_BANDS as f32;
    let (mut previous, mut over) = (0, 0);
    let mut widths: Vec<usize> = (1..=ERB_BANDS)
        .map(|band| {
            let bin = (to_hz(low + band as f32 * step) / bin_width).round() as i32;
            let mut count = bin - previous - over;
            over = (MIN_ERB_FREQS - count).max(0);
            count = count.max(MIN_ERB_FREQS);
            previous = bin;
            count as usize
        })
        .collect();
    widths[ERB_BANDS - 1] += 1;
    let excess = widths.iter().sum::<usize>() - DF_FREQS;
    widths[ERB_BANDS - 1] -= excess;
    widths
}

fn moments(values: &[f32]) -> (f32, f32) {
    let count = values.len() as f64;
    let mean = values.iter().map(|value| *value as f64).sum::<f64>() / count;
    let variance = values
        .iter()
        .map(|value| (*value as f64 - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0).max(1.0);
    (mean as f32, variance.sqrt() as f32)
}

fn hermitian(buffer: &mut [Complex32], bins: usize) {
    let size = buffer.len();
    for bin in 1..bins.min(size - bins + 1) {
        buffer[size - bin] = buffer[bin].conj();
    }
}

pub struct VoiceModel {
    encoder: Session,
    mask: Session,
    filter: Session,
    widths: Vec<usize>,
    bands: Vec<usize>,
    window: Vec<f32>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

impl VoiceModel {
    pub fn load(dir: &Path) -> Result<Self> {
        let widths = erb_widths();
        let bands = widths
            .iter()
            .enumerate()
            .flat_map(|(band, width)| std::iter::repeat_n(band, *width))
            .collect();
        let half = (DF_FFT / 2) as f64;
        let window = (0..DF_FFT)
            .map(|index| {
                let sin = (0.5 * PI * (index as f64 + 0.5) / half).sin();
                (0.5 * PI * sin * sin).sin() as f32
            })
            .collect();
        let mut planner = FftPlanner::new();
        Ok(Self {
            encoder: load_session(&dir.join("enc.onnx"))?,
            mask: load_session(&dir.join("erb_dec.onnx"))?,
            filter: load_session(&dir.join("df_dec.onnx"))?,
            widths,
            bands,
            window,
            forward: planner.plan_fft_forward(DF_FFT),
            inverse: planner.plan_fft_inverse(DF_FFT),
        })
    }

    fn infer(&mut self, erb: &[f32], spec: &[f32], frames: usize) -> Result<(Vec<f32>, Vec<f32>)> {
        let encoded = self.encoder.run(ort::inputs![
            "feat_erb" => TensorRef::from_array_view(([1usize, 1, frames, ERB_BANDS], erb))?,
            "feat_spec" => TensorRef::from_array_view(([1usize, 2, frames, DF_BINS], spec))?,
        ])?;
        let view = |name: &str| encoded[name].try_extract_array::<f32>();
        let outputs = self.mask.run(ort::inputs![
            "emb" => TensorRef::from_array_view(view("emb")?)?,
            "e3" => TensorRef::from_array_view(view("e3")?)?,
            "e2" => TensorRef::from_array_view(view("e2")?)?,
            "e1" => TensorRef::from_array_view(view("e1")?)?,
            "e0" => TensorRef::from_array_view(view("e0")?)?,
        ])?;
        let gains = outputs["m"].try_extract_tensor::<f32>()?.1.to_vec();
        drop(outputs);
        let outputs = self.filter.run(ort::inputs![
            "emb" => TensorRef::from_array_view(view("emb")?)?,
            "c0" => TensorRef::from_array_view(view("c0")?)?,
        ])?;
        let coefs = outputs["coefs"].try_extract_tensor::<f32>()?.1.to_vec();
        Ok((gains, coefs))
    }
}

pub struct VoiceChannel {
    analysis: Vec<f32>,
    synthesis: Vec<f32>,
    erb_norm: Vec<f32>,
    unit_norm: Vec<f32>,
    pending: Vec<f32>,
    spectra: Vec<Complex32>,
    erb: Vec<f32>,
    cplx: Vec<Complex32>,
    base: usize,
    done: usize,
    skip: usize,
}

impl Default for VoiceChannel {
    fn default() -> Self {
        Self {
            analysis: vec![0.0; DF_HOP],
            synthesis: vec![0.0; DF_HOP],
            erb_norm: ramp(ERB_NORM_INIT, ERB_BANDS),
            unit_norm: ramp(UNIT_NORM_INIT, DF_BINS),
            pending: Vec::new(),
            spectra: Vec::new(),
            erb: Vec::new(),
            cplx: Vec::new(),
            base: 0,
            done: 0,
            skip: DF_FFT - DF_HOP,
        }
    }
}

impl VoiceChannel {
    fn end(&self) -> usize {
        self.base + self.erb.len() / ERB_BANDS
    }

    pub fn push(
        &mut self,
        model: &mut VoiceModel,
        samples: &[f32],
        voice: &mut Vec<f32>,
    ) -> Result<()> {
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(samples);
        let (hops, rest) = pending.as_chunks::<DF_HOP>();
        hops.iter().for_each(|hop| self.analyze(model, hop));
        self.pending = rest.to_vec();
        while self.end() >= self.done + BLOCK_FRAMES + CONV_LOOKAHEAD {
            self.run(model, self.done + BLOCK_FRAMES, voice)?;
        }
        Ok(())
    }

    pub fn finish(&mut self, model: &mut VoiceModel, voice: &mut Vec<f32>) -> Result<()> {
        let mut tail = std::mem::take(&mut self.pending);
        tail.resize(tail.len() + DF_FFT, 0.0);
        tail.as_chunks::<DF_HOP>()
            .0
            .iter()
            .for_each(|hop| self.analyze(model, hop));
        let end = self.end();
        if end > self.done {
            self.run(model, end, voice)?;
        }
        Ok(())
    }

    fn analyze(&mut self, model: &VoiceModel, input: &[f32]) {
        let mut buffer: Vec<Complex32> = self
            .analysis
            .iter()
            .chain(input)
            .zip(&model.window)
            .map(|(sample, weight)| Complex32::new(sample * weight, 0.0))
            .collect();
        model.forward.process(&mut buffer);
        self.analysis.copy_from_slice(input);
        let norm = 2.0 * DF_HOP as f32 / (DF_FFT * DF_FFT) as f32;
        let spectrum: Vec<Complex32> = buffer[..DF_FREQS].iter().map(|bin| bin * norm).collect();
        let mut start = 0;
        for (width, state) in model.widths.iter().zip(&mut self.erb_norm) {
            let energy = spectrum[start..start + width]
                .iter()
                .map(Complex32::norm_sqr)
                .sum::<f32>()
                / *width as f32;
            let level = 10.0 * (energy + 1e-10).log10();
            *state = level * (1.0 - NORM_ALPHA) + *state * NORM_ALPHA;
            self.erb.push((level - *state) / 40.0);
            start += width;
        }
        for (bin, state) in spectrum.iter().zip(&mut self.unit_norm) {
            *state = bin.norm() * (1.0 - NORM_ALPHA) + *state * NORM_ALPHA;
            self.cplx.push(bin / state.sqrt());
        }
        self.spectra.extend(spectrum);
    }

    fn spectrum(&self, frame: usize, bin: usize) -> Complex32 {
        if frame < self.base || frame >= self.end() {
            return Complex32::default();
        }
        self.spectra[(frame - self.base) * DF_FREQS + bin]
    }

    fn run(&mut self, model: &mut VoiceModel, end: usize, voice: &mut Vec<f32>) -> Result<()> {
        let available = self.end();
        let start = self.done.saturating_sub(WARMUP_FRAMES).max(self.base);
        let frames = end - start;
        let mut erb = vec![0.0; frames * ERB_BANDS];
        let mut spec = vec![0.0; 2 * frames * DF_BINS];
        for index in 0..frames {
            let frame = start + index + CONV_LOOKAHEAD;
            if frame >= available {
                continue;
            }
            let local = frame - self.base;
            erb[index * ERB_BANDS..(index + 1) * ERB_BANDS]
                .copy_from_slice(&self.erb[local * ERB_BANDS..(local + 1) * ERB_BANDS]);
            for (bin, value) in self.cplx[local * DF_BINS..(local + 1) * DF_BINS]
                .iter()
                .enumerate()
            {
                spec[index * DF_BINS + bin] = value.re;
                spec[(frames + index) * DF_BINS + bin] = value.im;
            }
        }
        let (gains, coefs) = model.infer(&erb, &spec, frames)?;
        for frame in self.done..end {
            let index = frame - start;
            let mut enhanced = vec![Complex32::default(); DF_FFT];
            for (bin, value) in enhanced[..DF_FREQS].iter_mut().enumerate() {
                *value = self.spectrum(frame, bin) * gains[index * ERB_BANDS + model.bands[bin]];
            }
            for (bin, value) in enhanced[..DF_BINS].iter_mut().enumerate() {
                let taps = &coefs[(index * DF_BINS + bin) * DF_ORDER * 2..][..DF_ORDER * 2];
                *value = taps
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .map(|(tap, coef)| {
                        (frame + tap)
                            .checked_sub(DF_ORDER - 1 - DF_LOOKAHEAD)
                            .map_or(Complex32::default(), |source| self.spectrum(source, bin))
                            * Complex32::new(coef[0], coef[1])
                    })
                    .sum();
            }
            self.synthesize(model, &mut enhanced, voice);
        }
        self.done = end;
        let keep = self.done.saturating_sub(WARMUP_FRAMES).max(self.base) - self.base;
        self.spectra.drain(..keep * DF_FREQS);
        self.erb.drain(..keep * ERB_BANDS);
        self.cplx.drain(..keep * DF_BINS);
        self.base += keep;
        Ok(())
    }

    fn synthesize(&mut self, model: &VoiceModel, buffer: &mut [Complex32], voice: &mut Vec<f32>) {
        hermitian(buffer, DF_FREQS);
        model.inverse.process(buffer);
        for (index, (value, weight)) in buffer.iter().zip(&model.window).enumerate() {
            let sample = value.re * weight;
            if index < DF_HOP {
                let output = sample + self.synthesis[index];
                if self.skip > 0 {
                    self.skip -= 1;
                } else {
                    voice.push(output);
                }
            } else {
                self.synthesis[index - DF_HOP] = sample;
            }
        }
    }
}

pub struct StemModel {
    session: ModelSession,
    window: Vec<f32>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

fn reflect(signal: &[f32], left: usize, right: usize) -> Vec<f32> {
    let last = signal.len() - 1;
    (1..=left)
        .rev()
        .map(|offset| signal[offset])
        .chain(signal.iter().copied())
        .chain((1..=right).map(|offset| signal[last - offset]))
        .collect()
}

impl StemModel {
    pub fn load(dir: &Path, use_gpu: bool) -> Result<Self> {
        let window = (0..STEM_FFT)
            .map(|index| (0.5 - 0.5 * (2.0 * PI * index as f64 / STEM_FFT as f64).cos()) as f32)
            .collect();
        let mut planner = FftPlanner::new();
        Ok(Self {
            session: prepared_session(&dir.join("htdemucs_fwd.onnx"), use_gpu)?,
            window,
            forward: planner.plan_fft_forward(STEM_FFT),
            inverse: planner.plan_fft_inverse(STEM_FFT),
        })
    }

    fn spectrogram(&self, signal: &[f32]) -> Vec<Complex32> {
        let padded = reflect(
            signal,
            STEM_PAD,
            STEM_PAD + STEM_FRAMES * STEM_HOP - signal.len(),
        );
        let centered = reflect(&padded, STEM_FFT / 2, STEM_FFT / 2);
        let scale = 1.0 / (STEM_FFT as f32).sqrt();
        let mut cells = vec![Complex32::default(); STEM_CELLS];
        let mut buffer = vec![Complex32::default(); STEM_FFT];
        for frame in 0..STEM_FRAMES {
            let samples = &centered[(frame + 2) * STEM_HOP..][..STEM_FFT];
            for ((value, sample), weight) in buffer.iter_mut().zip(samples).zip(&self.window) {
                *value = Complex32::new(sample * weight, 0.0);
            }
            self.forward.process(&mut buffer);
            for (bin, value) in buffer[..STEM_BINS].iter().enumerate() {
                cells[bin * STEM_FRAMES + frame] = value * scale;
            }
        }
        cells
    }

    fn inverse_spectrogram(&self, cells: &[Complex32]) -> Vec<f32> {
        let frames = STEM_FRAMES + 4;
        let length = STEM_FFT + STEM_HOP * (frames - 1);
        let mut signal = vec![0f32; length];
        let mut envelope = vec![0f32; length];
        let scale = 1.0 / (STEM_FFT as f32).sqrt();
        let mut buffer = vec![Complex32::default(); STEM_FFT];
        for frame in 0..frames {
            let offset = frame * STEM_HOP;
            for (index, weight) in self.window.iter().enumerate() {
                envelope[offset + index] += weight * weight;
            }
            if !(2..STEM_FRAMES + 2).contains(&frame) {
                continue;
            }
            buffer.fill(Complex32::default());
            for (bin, value) in buffer[..STEM_BINS].iter_mut().enumerate() {
                *value = cells[bin * STEM_FRAMES + frame - 2];
            }
            hermitian(&mut buffer, STEM_BINS + 1);
            self.inverse.process(&mut buffer);
            for (index, (value, weight)) in buffer.iter().zip(&self.window).enumerate() {
                signal[offset + index] += value.re * scale * weight;
            }
        }
        let start = STEM_FFT / 2 + STEM_PAD;
        (start..start + STEM_SEGMENT)
            .map(|index| {
                if envelope[index] > ENVELOPE_FLOOR {
                    signal[index] / envelope[index]
                } else {
                    0.0
                }
            })
            .collect()
    }

    pub fn separate(&mut self, segment: [&[f32]; 2]) -> Result<Vec<f32>> {
        let mut spectral = vec![0f32; 4 * STEM_CELLS];
        for (channel, signal) in segment.iter().enumerate() {
            for (index, value) in self.spectrogram(signal).into_iter().enumerate() {
                spectral[2 * channel * STEM_CELLS + index] = value.re;
                spectral[(2 * channel + 1) * STEM_CELLS + index] = value.im;
            }
        }
        let (mean, std) = moments(&spectral);
        spectral
            .iter_mut()
            .for_each(|value| *value = (*value - mean) / (STD_EPSILON + std));
        let mut waveform: Vec<f32> = segment.concat();
        let (mean_t, std_t) = moments(&waveform);
        waveform
            .iter_mut()
            .for_each(|value| *value = (*value - mean_t) / (STD_EPSILON + std_t));
        let (masks, times) = self.session.run(|session| {
            let outputs = session.run(ort::inputs![
                "x" => TensorRef::from_array_view(([1usize, 4, STEM_BINS, STEM_FRAMES], &spectral[..]))?,
                "xt" => TensorRef::from_array_view(([1usize, 2, STEM_SEGMENT], &waveform[..]))?,
            ])?;
            Ok((
                outputs["x_out"].try_extract_tensor::<f32>()?.1.to_vec(),
                outputs["xt_out"].try_extract_tensor::<f32>()?.1.to_vec(),
            ))
        })?;
        let mut stems = vec![0f32; STEM_COUNT * 2 * STEM_SEGMENT];
        for (stream, output) in stems
            .as_chunks_mut::<STEM_SEGMENT>()
            .0
            .iter_mut()
            .enumerate()
        {
            let real = &masks[2 * stream * STEM_CELLS..][..STEM_CELLS];
            let imag = &masks[(2 * stream + 1) * STEM_CELLS..][..STEM_CELLS];
            let cells: Vec<Complex32> = real
                .iter()
                .zip(imag)
                .map(|(re, im)| Complex32::new(re * std + mean, im * std + mean))
                .collect();
            let time = &times[stream * STEM_SEGMENT..][..STEM_SEGMENT];
            for ((value, spectral), temporal) in output
                .iter_mut()
                .zip(self.inverse_spectrogram(&cells))
                .zip(time)
            {
                *value = spectral + temporal * std_t + mean_t;
            }
        }
        Ok(stems)
    }
}
