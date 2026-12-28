//! Offline Spleeter 2-stem inference. WinML owns the runtime; no Python or DLL
//! downloads. Sessions and tensor allocations stay on a dedicated worker.
use std::path::Path;
use windows::{
    core::{Interface, HSTRING},
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    AI::MachineLearning::{LearningModel, LearningModelBinding, LearningModelSession, TensorFloat},
};

const FRAMES: usize = 512;
const BINS: usize = 1024;
const SIZE: usize = 2 * FRAMES * BINS;

struct Apartment(std::marker::PhantomData<std::rc::Rc<()>>);
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization, never sent to another thread.
        unsafe { RoUninitialize() };
    }
}

struct Network {
    session: LearningModelSession,
    input: HSTRING,
    output: HSTRING,
}

impl Network {
    fn load(path: &Path) -> windows::core::Result<Self> {
        let model = LearningModel::LoadFromFilePath(&HSTRING::from(path.as_os_str()))?;
        Ok(Self {
            input: model.InputFeatures()?.GetAt(0)?.Name()?,
            output: model.OutputFeatures()?.GetAt(0)?.Name()?,
            session: LearningModelSession::CreateFromModel(&model)?,
        })
    }

    fn evaluate(&self, x: &TensorFloat) -> Result<Vec<f32>, String> {
        let run = || -> windows::core::Result<_> {
            let binding = LearningModelBinding::CreateFromSession(&self.session)?;
            binding.Bind(&self.input, x)?;
            let result = self.session.Evaluate(&binding, &HSTRING::new())?;
            if !result.Succeeded()? {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    result.ErrorStatus()?,
                )));
            }
            let y = result
                .Outputs()?
                .Lookup(&self.output)?
                .cast::<TensorFloat>()?;
            let data = y.GetAsVectorView()?;
            let mut out = vec![0f32; SIZE];
            let count = data.GetMany(0, &mut out)?;
            Ok((count, out))
        };
        let (count, out) = run().map_err(|e| e.to_string())?;
        if count as usize != SIZE || out.iter().any(|v| !v.is_finite()) {
            return Err("Invalid model output".into());
        }
        Ok(out)
    }
}

pub struct Separator {
    vocals: Network,
    backing: Network,
    _apartment: Apartment,
}

impl Separator {
    pub fn load(dir: &Path) -> Result<Self, String> {
        // SAFETY: this worker owns a matching apartment guard, dropped after the sessions.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|e| e.to_string())?;
        let apartment = Apartment(std::marker::PhantomData);
        let load = |name| Network::load(&dir.join(name)).map_err(|e| e.to_string());
        Ok(Self {
            vocals: load("vocals.onnx")?,
            backing: load("accompaniment.onnx")?,
            _apartment: apartment,
        })
    }

    fn mask(&self, magnitude: &[f32]) -> Result<Vec<f32>, String> {
        let x = TensorFloat::CreateFromShapeArrayAndDataArray(
            &[2, 1, FRAMES as i64, BINS as i64],
            magnitude,
        )
        .map_err(|e| e.to_string())?;
        let vocals = self.vocals.evaluate(&x)?;
        let mut backing = self.backing.evaluate(&x)?;
        for (a, v) in backing.iter_mut().zip(vocals) {
            let power = *a * *a;
            *a = (power + 5e-11) / (power + v * v + 1e-10);
        }
        Ok(backing)
    }
}

use crate::StreamDecoder;
use std::sync::Arc;

const RATE: usize = 44100;
const N: usize = 4096;
const HOP: usize = 1024;
const MARGIN: usize = 24;
const BLOCK: usize = FRAMES - 2 * MARGIN;
// Private worker protocol: sample count, rhythm change (ms), beat (ms), side.
const HEADER: usize = 13;
type Bin = [f32; 2];

/// Estimate percussive energy from a stereo-linked spectrogram. Sustained
/// notes form horizontal ridges, short drum hits span neighbouring frequencies.
fn percussion(magnitude: &[f32], f: usize, k: usize) -> f32 {
    let both = |t: usize, bin: usize| {
        let i = t * BINS + bin;
        magnitude[i] + magnitude[i + FRAMES * BINS]
    };
    let median = |mut a: [f32; 9]| *a.select_nth_unstable_by(4, f32::total_cmp).1;
    let harmonic = median(std::array::from_fn(|i| both(f + 2 * i - 8, k)));
    let lo = k.saturating_sub(4).min(BINS - 9);
    let hit = median(std::array::from_fn(|i| both(f, lo + i)));
    hit * hit / (hit * hit + 1.6 * harmonic * harmonic + 1e-12)
}

fn drum_cut(ms: f32, pivot: u32, beat: u32, incoming: bool) -> f32 {
    if pivot == 0 || beat == 0 { return 0.; }
    let offset = (ms - pivot as f32) / beat as f32;
    let x = if incoming { (-offset - 0.1) / 0.85 } else { (offset + 1.45) / 1.35 };
    let t = x.clamp(0., 1.);
    0.88 * t * t * (3. - 2. * t)
}

struct Transform {
    roots: Vec<Bin>,
    window: Vec<f32>,
}

impl Transform {
    fn new() -> Self {
        let angle = |n: usize| std::f32::consts::TAU * n as f32 / N as f32;
        let roots = (0..N / 2)
            .map(|k| [angle(k).cos(), -angle(k).sin()])
            .collect();
        Self {
            roots,
            window: (0..N).map(|i| 0.5 - 0.5 * angle(i).cos()).collect(),
        }
    }

    fn fft(&self, x: &mut [Bin], inverse: bool) {
        for i in 0..N {
            let j = i.reverse_bits() >> (usize::BITS - N.ilog2());
            if i < j {
                x.swap(i, j);
            }
        }
        let mut half = 1;
        while half < N {
            let step = N / (2 * half);
            for group in x.chunks_exact_mut(2 * half) {
                let (low, high) = group.split_at_mut(half);
                for (i, (a, b)) in low.iter_mut().zip(high).enumerate() {
                    let [re, im] = self.roots[i * step];
                    let im = if inverse { -im } else { im };
                    let r = b[0] * re - b[1] * im;
                    let j = b[0] * im + b[1] * re;
                    *b = [a[0] - r, a[1] - j];
                    *a = [a[0] + r, a[1] + j];
                }
            }
            half *= 2;
        }
    }
}

/// Decode just one edge with a little context on both sides.
/// All offsets here are stereo frames on the model's 44.1 kHz clock.
fn read_phrase(
    mut decoder: StreamDecoder,
    start_ms: u64,
    count: usize,
) -> Result<Vec<Bin>, String> {
    let margin = MARGIN * HOP;
    let rate = decoder.rate as u64;
    let start = start_ms * RATE as u64 / 1000;
    let from = start.saturating_sub(margin as u64);
    let total = count + 2 * margin + N;
    let offset = margin - (start - from) as usize;
    let first = from * rate / RATE as u64;
    if !decoder.seek(first)? {
        return Err("Missing audio for separation".into());
    }
    let channels = decoder.channels;
    let mut pcm = vec![[0.; 2]; total];
    let mut n = offset;
    let mut index = first;
    let mut prev = None;
    'decode: loop {
        for frame in decoder.samples().chunks_exact(channels) {
            let x = [frame[0], frame[1 % channels]];
            let a = prev.unwrap_or(x);
            while n < total {
                let pos = (from + (n - offset) as u64) * rate;
                if pos > index * RATE as u64 {
                    break;
                }
                let t = 1. - (index * RATE as u64 - pos) as f32 / RATE as f32;
                pcm[n] = [a[0] + t * (x[0] - a[0]), a[1] + t * (x[1] - a[1])];
                n += 1;
            }
            if n == total {
                break 'decode;
            }
            prev = Some(x);
            index += 1;
        }
        if !decoder.advance()? {
            break;
        }
    }
    if n + RATE / 20 < margin + count {
        return Err("Truncated audio".into());
    }
    Ok(pcm)
}

impl Separator {
    pub fn prepare_mix(decoder: StreamDecoder, blend: crate::Blend, incoming: bool) -> Result<Vec<u8>, String> {
        let (start, span) = if incoming {
            (blend.enter_ms, blend.intro_stem_ms())
        } else {
            (blend.leave_ms, blend.length_ms)
        };
        let mut bytes = Self::prepare(decoder, start, span)?;
        let pivot = if incoming { blend.intro_pivot_ms() } else { blend.echo_handoff_ms };
        bytes[4..8].copy_from_slice(&pivot.to_le_bytes());
        let beat = if incoming { blend.echo_ms } else { blend.echo_delay_ms().round() as u32 };
        bytes[8..12].copy_from_slice(&beat.to_le_bytes());
        bytes[12] = incoming as u8;
        Ok(bytes)
    }

    /// Only the requested span survives inference. No stems are written to disk.
    pub fn prepare(decoder: StreamDecoder, start_ms: u64, span_ms: u64) -> Result<Vec<u8>, String> {
        if !(1..=35_000).contains(&span_ms) {
            return Err("Invalid span".into());
        }
        let count = (span_ms as usize * RATE).div_ceil(1000);
        let pcm = read_phrase(decoder, start_ms, count)?;
        let mut bytes = Vec::with_capacity(HEADER + pcm.len() * 8);
        bytes.extend((count as u32).to_le_bytes());
        bytes.resize(HEADER, 0);
        for pair in pcm {
            for sample in pair {
                bytes.extend(sample.to_le_bytes());
            }
        }
        Ok(bytes)
    }

    pub fn infer(&self, mut source: impl std::io::Read) -> Result<Arc<[f32]>, String> {
        let mut header = [0; HEADER];
        source.read_exact(&mut header).map_err(|e| e.to_string())?;
        let count = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
        let pivot = u32::from_le_bytes(header[4..8].try_into().unwrap());
        let beat = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let incoming = header[12] != 0;
        if !(1..=35 * RATE).contains(&count) {
            return Err("Invalid frame count".into());
        }
        let mut raw = vec![0; (count + 2 * MARGIN * HOP + N) * 8];
        source.read_exact(&mut raw).map_err(|e| e.to_string())?;
        let pcm: Vec<Bin> = raw
            .chunks_exact(8)
            .map(|p| {
                [
                    f32::from_le_bytes(p[..4].try_into().unwrap()),
                    f32::from_le_bytes(p[4..].try_into().unwrap()),
                ]
            })
            .collect();
        drop(raw);
        let mut out = vec![0.; count * 2];
        let transform = Transform::new();
        let mut fft = vec![[0.; 2]; N];
        let mut spectra = vec![[0.; 2]; SIZE];
        let mut magnitude = vec![0.; SIZE];
        for block in (0..count.div_ceil(HOP)).step_by(BLOCK) {
            magnitude.fill(0.);
            let frames = (pcm.len() - block * HOP - N) / HOP + 1;
            // Each model takes [channel, batch, time, frequency] magnitudes.
            for c in 0..2 {
                for f in 0..FRAMES.min(frames) {
                    let start = (block + f) * HOP;
                    for (i, v) in fft.iter_mut().enumerate() {
                        *v = [pcm[start + i][c] * transform.window[i], 0.];
                    }
                    transform.fft(&mut fft, false);
                    let base = (c * FRAMES + f) * BINS;
                    spectra[base..base + BINS].copy_from_slice(&fft[..BINS]);
                    for (i, &[x, y]) in fft[..BINS].iter().enumerate() {
                        magnitude[base + i] = (x * x + y * y).sqrt();
                    }
                }
            }
            let mut mask = self.mask(&magnitude)?;
            // Discard context frames at chunk boundaries. Four overlapping squared
            // Hann windows sum to 1.5, and the inverse FFT is unnormalised.
            let first = if block == 0 { MARGIN - 3 } else { MARGIN };
            for f in first..MARGIN + BLOCK {
                let start = (block + f) * HOP;
                if start >= count + MARGIN * HOP {
                    break;
                }
                // Reuse the model's FFT and its context. No extra inference
                // or callback work, and no spectral change for matched tempos.
                if pivot != 0 {
                    let ms = (start + N / 2).saturating_sub(MARGIN * HOP) as f32 * 1000. / RATE as f32;
                    let depth = drum_cut(ms, pivot, beat, incoming);
                    if depth > 0. {
                        for k in 0..BINS {
                            let i = f * BINS + k;
                            let gain = 1. - depth * percussion(&magnitude, f, k);
                            mask[i] *= gain;
                            mask[i + FRAMES * BINS] *= gain;
                        }
                    }
                }
                for c in 0..2 {
                    let base = (c * FRAMES + f) * BINS;
                    fft.fill([0.; 2]);
                    for k in 0..BINS {
                        let [x, y] = spectra[base + k];
                        let gain = mask[base + k];
                        fft[k] = [x * gain, y * gain];
                        if k > 0 {
                            fft[N - k] = [x * gain, -y * gain];
                        }
                    }
                    transform.fft(&mut fft, true);
                    for i in
                        (MARGIN * HOP).saturating_sub(start)..N.min(count + MARGIN * HOP - start)
                    {
                        let dst = start + i - MARGIN * HOP;
                        out[2 * dst + c] += fft[i][0] * transform.window[i] / (N as f32 * 1.5);
                    }
                }
            }
        }
        if out.iter().any(|x| !x.is_finite()) {
            return Err("Invalid samples".into());
        }
        Ok(out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percussion_mask_preserves_a_sustained_note_and_detects_a_hit() {
        let mut mag = vec![0.; SIZE];
        let f = MARGIN;
        // A narrow sustained component in the left channel.
        for t in 0..FRAMES { mag[t * BINS + 32] = 1.; }
        assert!(percussion(&mag, f, 32) < 0.01);
        // A broadband attack in the right channel yields one shared stereo mask.
        mag[(FRAMES + f) * BINS..(FRAMES + f + 1) * BINS].fill(1.);
        assert!(percussion(&mag, f, 180) > 0.95);
        assert!(percussion(&mag, f, 32) < 0.4);
        assert!(percussion(&mag, MARGIN - 3, 0).is_finite());
        assert!(percussion(&mag, MARGIN + BLOCK - 1, BINS - 1).is_finite());
    }

    #[test]
    fn only_distant_tempos_duck_the_other_groove() {
        assert_eq!(drum_cut(0., 0, 0, true), 0.);
        assert!(drum_cut(2500., 3000, 500, false) < 0.5);
        assert!(drum_cut(2500., 3000, 500, true) > 0.8);
        assert_eq!(drum_cut(3000., 3000, 500, true), 0.);
        assert!(drum_cut(3000., 3000, 500, false) > 0.8);
    }

    #[test]
    fn transform_roundtrip() {
        let t = Transform::new();
        let mut x = vec![[0.; 2]; N];
        x[7] = [0.35, 0.];
        let original = x.clone();
        t.fft(&mut x, false);
        t.fft(&mut x, true);
        for (pair, expected) in x.iter().zip(original) {
            assert!((pair[0] / N as f32 - expected[0]).abs() < 1e-5);
        }
    }

    #[test]
    #[ignore = "requires a synthetic speech fixture and verified models"]
    fn real_speech() {
        let path = std::env::var_os("SPOTIRUST_TEST_MODEL").unwrap();
        let path = Path::new(&path);
        let models = Separator::load(path).unwrap();
        let decoder = || StreamDecoder::file(&path.join("speech.wav")).unwrap();
        let dry = read_phrase(decoder(), 0, 3 * RATE).unwrap();
        let data = Separator::prepare(decoder(), 0, 3000).unwrap();
        let backing = models.infer(data.as_slice()).unwrap();
        assert_eq!(backing.len(), 6 * RATE);
        let dry_energy: f32 = dry[MARGIN * HOP..][..3 * RATE]
            .iter()
            .map(|x| x[0] * x[0] + x[1] * x[1])
            .sum();
        let energy: f32 = backing.iter().map(|x| x * x).sum();
        eprintln!(
            "Speech test power change: {:.2} dB",
            10. * (energy / dry_energy).log10()
        );
        assert!(dry_energy > 0.1 && energy > 0. && energy < dry_energy * 0.5);
        let mask = models.mask(&vec![1.; SIZE]).unwrap();
        let (min, max) = mask
            .iter()
            .fold((1f32, 0f32), |(l, h), &v| (l.min(v), h.max(v)));
        eprintln!("mask range {min} - {max}");
        assert!(min >= 0. && max <= 1. && max - min > 0.05);
    }
}
