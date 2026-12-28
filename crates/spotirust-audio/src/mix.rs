//! How one song goes over into the next: the curves, the filters, and where a song is while its
//! speed changes.
use crate::eq::{Biquad, State};
use serde::{Deserialize, Serialize};

const MIN_BLEND_MS: u64 = 250;
const GLIDE_SECS: u64 = 8;
const LOWS_HZ: f32 = 200.;
const HIGHS_HZ: f32 = 2500.;
const FLAT_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Most points a hand-shaped transition curve can hold.
pub const CURVE_POINTS: usize = 8;

/// A point of a custom transition curve, both axes from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurvePoint {
    pub position: f32,
    pub value: f32,
}

/// A hand-shaped curve. Its points are deviations from the chosen style's
/// curve, so untouched stretches keep the exact style shape.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curve {
    pub points: [CurvePoint; CURVE_POINTS],
    pub len: u8,
}
impl Default for Curve {
    fn default() -> Self {
        Self { points: [CurvePoint::default(); CURVE_POINTS], len: 0 }
    }
}
impl Curve {
    pub fn from_points(points: &[(f32, f32)]) -> Self {
        let mut out = Self::default();
        let mut sorted: Vec<(f32, f32)> = points.iter().map(|&(x, y)| (x.clamp(0., 1.), y.clamp(0., 1.))).collect();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        sorted.truncate(CURVE_POINTS);
        for (i, (x, y)) in sorted.into_iter().enumerate() {
            out.points[i] = CurvePoint { position: x, value: y };
            out.len = i as u8 + 1;
        }
        out
    }
    pub fn is_active(&self) -> bool {
        self.len >= 2
    }
    pub fn points(&self) -> &[CurvePoint] {
        &self.points[..(self.len as usize).min(CURVE_POINTS)]
    }
    /// Applies the stored deviations on top of `base` at `progress`.
    pub fn sample(&self, progress: f32, base: impl Fn(f32) -> f32) -> f32 {
        let pts = self.points();
        if pts.len() < 2 {
            return base(progress).clamp(0., 1.);
        }
        let x = progress.clamp(0., 1.);
        let delta = |p: &CurvePoint| p.value - base(p.position);
        let dx = if x <= pts[0].position {
            delta(&pts[0])
        } else if x >= pts[pts.len() - 1].position {
            delta(&pts[pts.len() - 1])
        } else {
            let i = pts.windows(2).position(|w| x >= w[0].position && x <= w[1].position).unwrap_or(pts.len() - 2);
            let (a, b) = (&pts[i], &pts[i + 1]);
            let span = (b.position - a.position).max(1e-5);
            let t = ((x - a.position) / span).clamp(0., 1.);
            let t = t * t * (3. - 2. * t);
            let d0 = delta(a);
            let d1 = delta(b);
            d0 + (d1 - d0) * t
        };
        (base(x) + dx).clamp(0., 1.)
    }
}

/// How a song goes over into the next. `leave_ms` and `enter_ms` are positions in the songs,
/// `length_ms` is time that passes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Blend {
    pub leave_ms: u64,
    pub enter_ms: u64,
    pub length_ms: u64,
    /// Number of synchronized bars. Zero for a free-time crossfade.
    pub bars: u8,
    /// How fast the incoming song plays while both sound. It glides back to 1 after that.
    pub speed: f32,
    /// AutoMix eases the decks to the new tempo during the last part of the overlap.
    /// Zero keeps the playlist editor's fixed rate and post-transition glide.
    pub glide_ms: u32,
    pub volume: VolumeBlend,
    pub eq: EqBlend,
    pub filter: FilterBlend,
    /// Hand-shaped curve overrides for each lane (outgoing, incoming).
    pub volume_out: Curve,
    pub volume_in: Curve,
    pub eq_out: Curve,
    pub eq_in: Curve,
    pub filter_out: Curve,
    pub filter_in: Curve,
    /// Length of the outgoing phrase to repeat, in milliseconds (zero disables looping).
    pub loop_ms: u32,
    pub halve_loop: bool,
    /// Delay in ms for an echo effect, 0 when off.
    pub echo_ms: u32,
    /// Wet level of the echo, 0..1.
    pub echo_amount: f32,
    /// Amount fed back into the delay line. A single tap has no feedback.
    pub echo_feedback: f32,
    /// Whether the echo is cut at the end instead of ringing out.
    pub echo_cut: bool,
    /// AutoMix downbeat for the bass crossover and echo send.
    /// Zero retains the editor's normal delay.
    pub echo_handoff_ms: u32,
    /// Original outgoing pulse. Half/double time need not match the incoming interval.
    pub outgoing_beat_ms: u32,
    /// Wet level of the reverb, 0..1.
    pub reverb_amount: f32,
    /// Whether the reverb is cut at the end.
    pub reverb_cut: bool,
    /// Reverb peaks at the middle instead of building to the end.
    pub reverb_centre: bool,
}

impl Blend {
    pub(crate) fn echo_delay_ms(&self) -> f32 {
        if self.echo_handoff_ms != 0 && self.outgoing_beat_ms != 0 {
            self.outgoing_beat_ms as f32
        } else if self.echo_handoff_ms != 0 && self.glide_ms != 0 {
            self.echo_ms as f32 / self.speed.max(0.8)
        } else {
            self.echo_ms as f32
        }
    }

    /// The echo pivot lives on the output clock. Stems use incoming source time.
    pub fn intro_pivot_ms(&self) -> u32 {
        if self.echo_handoff_ms != 0 && self.glide_ms != 0 {
            (self.echo_handoff_ms as f64 * self.speed as f64).round() as u32
        } else { self.echo_handoff_ms }
    }

    /// Limit separation to the opening, then restore the incoming lead vocal.
    pub fn intro_stem_ms(&self) -> u64 {
        if self.echo_handoff_ms > 0 {
            return (u64::from(self.intro_pivot_ms()) + u64::from(self.echo_ms)).min(self.incoming_ms().ceil() as u64);
        }
        (self.incoming_ms() * 0.44).round().clamp(1., 9000.) as u64
    }

    /// Short automatic beat matches play the original ending and release
    /// the incoming tempo only once the outgoing deck has gone silent.
    pub(crate) fn direct_sync(&self) -> bool {
        self.bars > 0 && self.loop_ms == 0 && self.glide_ms > 0 && self.echo_handoff_ms == 0
    }

    /// A symmetric glide spends half its duration at each rate on average.
    pub fn incoming_ms(&self) -> f64 {
        let duration = self.length_ms as f64;
        if self.direct_sync() { return duration * self.speed as f64; }
        let glide = self.glide_ms.min(self.length_ms as u32) as f64;
        duration + (self.speed as f64 - 1.) * (duration - glide * 0.5)
    }

    /// Index in the outgoing phrase. Halving keeps the beginning of the phrase on beat.
    pub fn loop_position(&self, at: u64, period: u64, length: u64) -> u64 {
        if period == 0 {
            return at;
        }
        let mut period = period;
        if self.halve_loop {
            for fraction in [2, 4, 8, 16] {
                if at < length - length / fraction {
                    break;
                }
                period = (period / 2).max(1);
            }
        }
        at % period
    }

    /// Displayed fade value of one lane, including a custom volume curve.
    fn volume_display(&self, incoming: bool, progress: f32) -> f32 {
        let base = |x: f32| {
            let (leaves, enters) = self.volume.gains(x, 0.0025);
            let gain = if incoming { enters } else { leaves };
            if self.volume == VolumeBlend::Smooth { gain * gain } else { gain }
        };
        let curve = if incoming { &self.volume_in } else { &self.volume_out };
        if curve.is_active() { curve.sample(progress, base) } else { base(progress) }
    }
    /// Gain for one lane at `progress`, matching the displayed volume curve.
    fn volume_gain(&self, incoming: bool, progress: f32, cut: f32) -> f32 {
        let (leaves, enters) = self.volume.gains(progress, cut);
        let base = if incoming { enters } else { leaves };
        let curve = if incoming { &self.volume_in } else { &self.volume_out };
        if !curve.is_active() {
            return base;
        }
        let shown = self.volume_display(incoming, progress);
        if self.volume == VolumeBlend::Smooth { shown.max(0.).sqrt() } else { shown }
    }
    /// How much of the outgoing and incoming bass is cut at `progress`.
    fn eq_swaps(&self, progress: f32) -> (f32, f32) {
        let base = self.eq.bass(progress).unwrap_or_default();
        let out = if self.eq_out.is_active() {
            let y = self.eq_out.sample(progress, |x| 0.5 * (1. - self.eq.bass(x).unwrap_or_default()));
            (1. - 2. * y).clamp(0., 1.)
        } else {
            base
        };
        let incoming = if self.eq_in.is_active() {
            let y = self.eq_in.sample(progress, |x| 0.5 * self.eq.bass(x).unwrap_or_default());
            (2. * y).clamp(0., 1.)
        } else {
            base
        };
        (out, incoming)
    }
    /// Normalized filter cutoff of one lane, including a custom curve.
    fn filter_cutoff(&self, incoming: bool, progress: f32) -> Option<f32> {
        let base = self.filter.cutoff(incoming, progress)?;
        let curve = if incoming { &self.filter_in } else { &self.filter_out };
        Some(if curve.is_active() {
            curve.sample(progress, |x| self.filter.cutoff(incoming, x).unwrap_or(base))
        } else {
            base
        })
    }

    /// Makes it fit two songs of these lengths. `None` when there is not enough left to blend.
    pub(crate) fn fit(mut self, song_ms: u64, next_ms: u64) -> Option<Self> {
        self.length_ms = self.length_ms.min(song_ms.saturating_sub(self.leave_ms)).min(next_ms);
        let timed_echo = self.echo_handoff_ms > 0 && self.glide_ms > 0
            && u64::from(self.echo_handoff_ms) + u64::from(self.glide_ms) == self.length_ms
            && (0.8..=1.25).contains(&self.speed);
        let synced = self.direct_sync() && (0.8..=1.25).contains(&self.speed);
        if !timed_echo && !synced && !(0.9..=1.1).contains(&self.speed) {
            self.speed = 1.;
        }
        let heard = self.incoming_ms().ceil() as u64;
        self.enter_ms = self.enter_ms.min(next_ms.saturating_sub(heard));
        (self.length_ms >= MIN_BLEND_MS).then_some(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VolumeBlend {
    /// Equal power smooth crossfade.
    #[default]
    Smooth,
    Linear,
    /// Both stay loud in the middle third.
    Overlap,
    /// A hard change in the middle.
    Cut,
    /// Symmetric smooth fade in and out.
    FadeInFadeOut,
    /// The incoming song comes in quickly, the outgoing fades away.
    CutInFadeOut,
    /// The incoming song fades in, the outgoing cuts near the end.
    FadeInCutOut,
    /// Slow incoming and quick outgoing.
    FadeInFastOut,
    /// Slow incoming and fast outgoing.
    SlowInFastOut,
    /// Both duck in the middle.
    Switcheroo,
}

impl VolumeBlend {
    pub const ALL: [Self; 10] = [
        Self::Smooth, Self::Overlap, Self::FadeInFadeOut, Self::CutInFadeOut, Self::FadeInCutOut,
        Self::Cut, Self::Linear, Self::FadeInFastOut, Self::SlowInFastOut, Self::Switcheroo,
    ];

    /// Gain of the outgoing and the incoming song. A cut takes `cut` on each side of the middle.
    pub fn gains(self, progress: f32, cut: f32) -> (f32, f32) {
        let smooth = |x: f32| x * x * (3. - 2. * x);
        match self {
            Self::Smooth => {
                let (enters, leaves) = (progress * std::f32::consts::FRAC_PI_2).sin_cos();
                (leaves, enters)
            }
            Self::Linear => (1. - progress, progress),
            Self::Overlap => ((3. * (1. - progress)).min(1.), (3. * progress).min(1.)),
            Self::Cut => {
                let enters = ramp(progress, 0.5 - cut, 0.5 + cut);
                (1. - enters, enters)
            }
            Self::FadeInFadeOut => (1. - smooth(progress), smooth(progress)),
            Self::CutInFadeOut => (1. - smooth(progress), (3. * progress).min(1.)),
            Self::FadeInCutOut => (1. - ramp(progress, 0.66, 1.0), smooth(progress)),
            Self::FadeInFastOut => ((1. - progress).powf(1.5), progress * progress),
            Self::SlowInFastOut => ((1. - progress).sqrt(), progress * progress),
            Self::Switcheroo => ((1. - progress).powi(4), progress.powi(4)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqBlend {
    #[default]
    None,
    /// The lows change over in the middle, so two bass lines never play at once.
    BassSwap,
    /// The highs of the incoming song come first, then its mids, then its lows.
    Rise,
    /// The three bands cross over separately, like Spotify's Blend preset.
    EqSwap,
    /// Bass swap near the end of the transition.
    BassSwapAtEnd,
    /// Bass swap near the start of the transition.
    BassSwapAtStart,
    /// A quick bass cut around the middle.
    BassCuts,
    /// A long bass cut.
    NoBass,
    /// Fade out of the outgoing bass near the start.
    StartFadeOut,
    /// The outgoing bass fades away gradually.
    BassFadeOut,
}

impl EqBlend {
    /// Proportion of bass transferred to the incoming track.
    pub fn bass(self, progress: f32) -> Option<f32> {
        Some(match self {
            Self::None => return None,
            Self::BassSwap => ramp(progress, 0.495, 0.505),
            Self::BassSwapAtEnd => ramp(progress, 0.745, 0.755),
            Self::BassSwapAtStart => ramp(progress, 0.245, 0.255),
            Self::StartFadeOut => ramp(progress, 0.05, 0.25),
            Self::BassCuts => ramp(progress, 0.47, 0.53),
            Self::NoBass => ramp(progress, 0.33, 0.66),
            Self::BassFadeOut => ramp(progress, 0.2, 0.9),
            Self::Rise | Self::EqSwap => ramp(progress, 0.66, 0.76),
        })
    }

    pub const ALL: [Self; 10] = [
        Self::BassSwap, Self::BassSwapAtEnd, Self::BassSwapAtStart, Self::EqSwap, Self::BassCuts,
        Self::NoBass, Self::StartFadeOut, Self::BassFadeOut, Self::None, Self::Rise,
    ];
    /// The options shown in the Spotify control menu, in order.
    pub const MENU: [Self; 9] = [
        Self::BassSwap, Self::BassSwapAtEnd, Self::BassSwapAtStart, Self::EqSwap, Self::BassCuts,
        Self::NoBass, Self::StartFadeOut, Self::BassFadeOut, Self::None,
    ];
}

/// A filter sweep on the outgoing or incoming song.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterBlend {
    #[default]
    None,
    LowPass,
    HighPass,
    LowPassIn,
    HighPassIn,
    LowPassInLowPass,
    LowPassInHighPass,
    HighPassInHighPass,
    HighPassInLowPass,
    HighPassHalf,
    NoiseOutEnd,
}

impl FilterBlend {
    pub const ALL: [Self; 11] = [
        Self::None, Self::LowPass, Self::HighPass, Self::LowPassIn, Self::HighPassIn,
        Self::LowPassInLowPass, Self::LowPassInHighPass, Self::HighPassInHighPass,
        Self::HighPassInLowPass, Self::HighPassHalf, Self::NoiseOutEnd,
    ];
    /// The options shown in the Spotify control menu, in order.
    pub const MENU: [Self; 11] = [
        Self::LowPass, Self::LowPassIn, Self::LowPassInLowPass, Self::LowPassInHighPass,
        Self::HighPass, Self::HighPassIn, Self::HighPassInHighPass, Self::HighPassInLowPass,
        Self::HighPassHalf, Self::NoiseOutEnd, Self::None,
    ];

    /// Normalized cutoff for the editor and the audio callback, from bass to treble.
    pub fn cutoff(self, incoming: bool, progress: f32) -> Option<f32> {
        if incoming {
            return match self {
                Self::LowPassIn | Self::LowPassInLowPass | Self::LowPassInHighPass => Some(progress),
                Self::HighPassIn | Self::HighPassInHighPass | Self::HighPassInLowPass => Some(1. - progress),
                _ => None,
            };
        }
        match self {
            Self::LowPass | Self::LowPassInLowPass | Self::HighPassInLowPass => Some(1. - progress),
            Self::HighPass | Self::HighPassInHighPass | Self::LowPassInHighPass => Some(progress),
            Self::HighPassHalf => Some(ramp(progress, 0.5, 1.)),
            _ => None,
        }
    }
    fn biquad(self, incoming: bool, cutoff: f32, rate: f32) -> Option<Biquad> {
        let low_pass = if incoming {
            matches!(self, Self::LowPassIn | Self::LowPassInLowPass | Self::LowPassInHighPass)
        } else {
            matches!(self, Self::LowPass | Self::LowPassInLowPass | Self::HighPassInLowPass)
        };
        Some(if low_pass {
            Biquad::lowpass(rate, 200. * 90f32.powf(cutoff), FLAT_Q)
        } else {
            Biquad::highpass(rate, 20. * 400f32.powf(cutoff), FLAT_Q)
        })
    }
}

/// Keep the dry outgoing audio even when looping is off. A loop selected halfway
/// through a transition can then play the correct beat on the very next frame.
pub(crate) struct Phrase {
    samples: Vec<f32>,
    rate: u64,
    seam: u64,
}

impl Phrase {
    pub(crate) fn new(rate: u32, channels: usize, length: u64) -> Self {
        let rate = u64::from(rate);
        let frames = length.min(rate * 35);
        Self { samples: vec![0.; frames as usize * channels], rate, seam: rate / 250 }
    }

    pub(crate) fn frames(&self, channels: usize) -> u64 {
        (self.samples.len() / channels) as u64
    }

    /// Rebuild the beginning of a moved loop on the decoder thread.
    pub(crate) fn write(&mut self, offset: usize, samples: &[f32]) {
        let count = samples.len().min(self.samples.len() - offset);
        self.samples[offset..offset + count].copy_from_slice(&samples[..count]);
    }

    /// The outgoing stem is already time-aligned. Play its actual ending once.
    pub(crate) fn apply_backing(&mut self, blend: &Blend, at: u64, length: u64, frame: &mut [f32], backing: Option<&[f32]>) {
        let Some(samples) = backing else { return self.apply(blend, at, length, frame) };
        let pos = at as f64 * 44100. / self.rate as f64;
        let index = pos as usize * 2;
        if index + 1 >= samples.len() { return; }
        let frac = pos.fract() as f32;
        let fade = (length / 4).min(self.rate * 5);
        let t = (at as f32 / fade.max(1) as f32).min(1.);
        let wet = t * t * (3. - 2. * t);
        let channel = |c: usize| {
            let a = samples[index+c];
            a + (samples.get(index+c+2).copied().unwrap_or(a) - a) * frac
        };
        let mono = frame.len() == 1;
        for (c, sample) in frame.iter_mut().enumerate() {
            let stem = if mono { (channel(0) + channel(1)) * 0.5 } else { channel(c % 2) };
            *sample += (stem - *sample) * wet;
        }
    }

    fn clock(&self, blend: &Blend, at: u64, length: u64) -> f64 {
        let glide = (u64::from(blend.glide_ms) * self.rate / 1000).min(length);
        let elapsed = at.saturating_sub(length - glide) as f64;
        if elapsed > 0. && blend.speed != 1. {
            at as f64 + (1. / blend.speed as f64 - 1.) * glide_distance(elapsed, glide)
        } else {
            at as f64
        }
    }

    pub(crate) fn apply(&mut self, blend: &Blend, at: u64, length: u64, frame: &mut [f32]) {
        let channels = frame.len();
        let capacity = self.frames(channels);
        if at < capacity {
            self.write(at as usize * channels, frame);
        }
        let period = (u64::from(blend.loop_ms) * self.rate + 500) / 1000;
        if period == 0 || period >= length || period > capacity {
            return;
        }
        // The loop is recorded at the old tempo. Read it on the very same
        // beat clock as the incoming deck while that deck returns to 1x.
        let clock = self.clock(blend, at, length);
        let tick = clock as u64;
        let pos = blend.loop_position(tick, period, length);
        if pos == at {
            return;
        }
        let start = pos as usize * channels;
        // At the first automatic wrap the dry continuation is still available.
        // Fade across real samples instead of holding a constant for 4 ms.
        if blend.glide_ms != 0 && !blend.halve_loop && at >= period && at < period + self.seam && tick >= period {
            let t = (at - period) as f32 / self.seam as f32;
            let wet = t * t * (3. - 2. * t);
            for (i, sample) in frame.iter_mut().enumerate() {
                let x = self.samples[start + i];
                let next = self.samples[((pos + 1) % period) as usize * channels + i];
                *sample += (x + (next - x) * clock.fract() as f32 - *sample) * wet;
            }
            return;
        }
        frame.copy_from_slice(&self.samples[start..start + channels]);
        let frac = (clock - tick as f64) as f32;
        if frac > 0. && pos + 1 < period {
            for (i, sample) in frame.iter_mut().enumerate() {
                *sample += (self.samples[start + channels + i] - *sample) * frac;
            }
        }
        // Ease the sample discontinuity at the wrap without shortening the beat.
        if pos < self.seam && !(blend.glide_ms != 0 && !blend.halve_loop && tick < 2 * period) {
            let last = blend.loop_position(tick - pos - 1, period, length) as usize * channels;
            let weight = pos as f32 / self.seam as f32;
            for (i, sample) in frame.iter_mut().enumerate() {
                *sample = self.samples[last + i] * (1. - weight) + *sample * weight;
            }
        }
    }
}

// Integral of smoothstep. The two decks must follow the same clock during the glide.
fn glide_distance(elapsed: f64, glide: u64) -> f64 {
    let t = elapsed / glide as f64;
    elapsed * t * t * (1. - 0.5 * t)
}

/// From 0 to 1 while `x` goes from `from` to `to`.
fn ramp(x: f32, from: f32, to: f32) -> f32 {
    ((x - from) / (to - from)).clamp(0., 1.)
}

// Stereo-linked transient attenuation for the background deck only. Sustained
// notes recover their gain between drum hits. No analysis buffers in the callback.
#[derive(Default, Clone, Copy)]
struct Attack {
    fast: f32,
    slow: f32,
    last: [f32; 2],
    reduction: f32,
}

impl Attack {
    fn update(&mut self, frame: &[f32], coeff: [f32; 4]) -> f32 {
        // Include slope so a bright click over a sustained chord is detected
        // before the much slower bass envelope reaches its maximum.
        let mut power = 0.;
        for (&x, previous) in frame.iter().zip(&mut self.last) {
            let slope = x - *previous;
            *previous = x;
            power += x * x + 400. * slope * slope;
        }
        self.fast += (power - self.fast) * coeff[0];
        self.slow += (power - self.slow) * coeff[1];
        let target = ramp(self.fast / self.slow.max(1e-7), 2.8, 6.);
        let speed = if target > self.reduction { coeff[2] } else { coeff[3] };
        self.reduction += (target - self.reduction) * speed;
        self.reduction
    }
}
/// Mixes two songs frame by frame. The callback owns it, so a blend needs no new memory.
pub(crate) struct Blender {
    rate: f32,
    /// The frame of each song to mix next.
    pub(crate) from: Vec<f32>,
    pub(crate) to: Vec<f32>,
    no_lows: Biquad,
    highs: Biquad,
    sweep: Option<Biquad>,
    sweep_in: Option<Biquad>,
    states: Vec<[State; 5]>,
    decay: f32,
    echo: Vec<Vec<f32>>,
    echo_at: Vec<usize>,
    rev: Vec<[Vec<f32>; 3]>,
    rev_at: Vec<[usize; 3]>,
    noise: u32,
    noise_level: f32,
    // Linked stereo envelope for AutoMix. Keep the two channels at identical gain.
    mix_power: f32,
    reference_power: f32,
    mix_gain: f32,
    peak_history: Vec<[f32; 12]>,
    linked_peak: f32,
    peak_release: f32,
    attacks: [Attack; 2],
    background: Biquad,
    background_states: Vec<[State; 2]>,
    attack_coeff: [f32; 4],
}

impl Blender {
    pub(crate) fn new(rate: u32, channels: usize) -> Self {
        let rate = rate.max(1) as f32;
        Self {
            rate,
            from: vec![0.; channels],
            to: vec![0.; channels],
            no_lows: Biquad::highpass(rate, LOWS_HZ, FLAT_Q),
            highs: Biquad::highpass(rate, HIGHS_HZ, FLAT_Q),
            sweep: None,
            sweep_in: None,
            states: vec![[State::default(); 5]; channels],
            decay: (-1. / (0.004 * rate)).exp(),
            echo: vec![vec![0.; (rate * 1.1) as usize + 4]; channels],
            echo_at: vec![0; channels],
            rev: (0..channels).map(|_| [vec![0.; (rate * 0.0297) as usize + 4], vec![0.; (rate * 0.0371) as usize + 4], vec![0.; (rate * 0.0411) as usize + 4]]).collect(),
            rev_at: vec![[0; 3]; channels],
            noise: 1,
            noise_level: 0.,
            mix_power: 0.,
            reference_power: 0.,
            mix_gain: 1.,
            peak_history: vec![[0.; 12]; channels],
            linked_peak: 0.,
            peak_release: (-1. / (0.025 * rate)).exp(),
            attacks: [Attack::default(); 2],
            background: Biquad::lowpass(rate, 2400., FLAT_Q),
            background_states: vec![[State::default(); 2]; channels],
            attack_coeff: [0.00045, 0.11, 0.00020, 0.026].map(|s| 1. - (-1. / (s * rate)).exp()),
        }
    }

    pub(crate) fn begin(&mut self) {
        self.from.fill(0.);
        self.to.fill(0.);
        for b in &mut self.echo { b.fill(0.); }
        self.echo_at.fill(0);
        for c in &mut self.rev {
            for b in c { b.fill(0.); }
        }
        self.rev_at.fill([0; 3]);
        self.noise_level = 0.;
        self.mix_power = 0.;
        self.reference_power = 0.;
        self.mix_gain = 1.;
        self.peak_history.fill([0.; 12]);
        self.linked_peak = 0.;
        self.reset_filters();
    }

    pub(crate) fn reset_filters(&mut self) {
        self.states.fill([State::default(); 5]);
        self.attacks = [Attack::default(); 2];
        self.background_states.fill([State::default(); 2]);
        self.sweep = None;
        self.sweep_in = None;
    }

    /// The song ended before the blend did, and a jump to silence would click.
    pub(crate) fn die_away(&mut self, leaves: bool) {
        let frame = if leaves { &mut self.from } else { &mut self.to };
        frame.iter_mut().for_each(|x| *x *= self.decay)
    }

    /// Mixes frame `at` of a blend that takes `length`.
    pub(crate) fn mix(&mut self, blend: &Blend, at: u64, length: u64, out: &mut [f32]) {
        let progress = at as f32 / length as f32;
        let cut = 0.0025 * self.rate / length as f32;
        let echo = blend.echo_handoff_ms != 0;
        let automatic = echo || blend.glide_ms != 0;
        let offset = at as f32 * 1000. / self.rate - blend.echo_handoff_ms as f32;
        let beat_ms = blend.echo_delay_ms();
        let pivot = match blend.eq {
            EqBlend::BassSwapAtStart => 0.25,
            EqBlend::BassSwapAtEnd => 0.75,
            _ => 0.5,
        };
        let (leaves, enters) = if automatic {
            // Spread the melodic overlap over both phrases. The downbeat
            // determines where the bass changes hands, not when a song ends.
            let x = if echo {
                let lead = blend.echo_handoff_ms as f32;
                let tail = (length as f32 * 1000. / self.rate - lead).max(1.);
                let phase = if offset < 0. {
                    0.53 * ramp(offset, -lead, 0.)
                } else {
                    0.53 + 0.47 * ramp(offset, 0., tail)
                };
                0.75 * phase + 0.25 * progress
            } else { progress };
            let smooth = x * x * (3. - 2. * x);
            // Bring sustained notes forward early and leave space at both
            // ends for a click-free return to the unprocessed recording.
            let fade = if echo && blend.glide_ms == 0 {
                let edge = (2. * x.min(1. - x)).clamp(0., 1.);
                let t = (edge / 0.68).min(1.);
                let shape = 0.36 * edge + 0.64 * t * t * (3. - 2. * t);
                if x < 0.5 { 0.5 * shape } else { 1. - 0.5 * shape }
            } else if echo { 0.60 * x + 0.40 * smooth } else { smooth };
            VolumeBlend::Smooth.gains(fade, cut)
        } else {
            (blend.volume_gain(false, progress, cut), blend.volume_gain(true, progress, cut))
        };
        // Capture filtered sustain around the handoff. Repeat on the NEW
        // grid, keeping the old grid solely for the bass swap and stems.
        let free_echo = echo && blend.glide_ms == 0 && blend.echo_ms > 0;
        let delay_ms = if free_echo { blend.echo_ms as f32 } else { beat_ms };
        let send = if free_echo {
            ramp(offset, -0.04 * beat_ms, 0.) * (1. - ramp(offset, 0.42 * delay_ms, 0.85 * delay_ms)) * leaves
        } else if echo {
            ramp(offset, -beat_ms - 10., -beat_ms) * (1. - ramp(offset, -18., -4.)) * (1. - progress)
        } else {
            1.
        };
        if at % 32 == 0 {
            self.sweep = blend.filter_cutoff(false, progress).and_then(|c| blend.filter.biquad(false, c, self.rate));
            self.sweep_in = blend.filter_cutoff(true, progress).and_then(|c| blend.filter.biquad(true, c, self.rate));
        }
        if blend.filter == FilterBlend::NoiseOutEnd {
            self.noise = self.noise.wrapping_mul(1664525).wrapping_add(1013904223);
            let white = self.noise as i32 as f32 / i32::MAX as f32;
            self.noise_level += (white - self.noise_level) * 0.15;
        }
        // Every filter is faded in or out against the plain song, as switching it would click.
        let sweep = ramp(progress, 0., 0.1) as f64;
        let (swap_out, swap_in) = if echo {
            let t = ramp(offset, -0.68 * beat_ms, -0.04 * beat_ms);
            let swap = t * t * (3. - 2. * t);
            (swap, swap)
        } else if automatic {
            let t = ramp(progress, pivot - 0.18, pivot + 0.18);
            let swap = t * t * (3. - 2. * t);
            (swap, swap)
        } else {
            blend.eq_swaps(progress)
        };
        let (leaves, enters) = if echo {
            let from = self.attacks[0].update(&self.from, self.attack_coeff);
            let to = self.attacks[1].update(&self.to, self.attack_coeff);
            // The dominant deck retains its full transients. Only the other
            // side loses attack, in proportion to the bass crossover.
            (leaves * (1. - 0.90 * from * swap_out),
             enters * (1. - 0.90 * to * (1. - swap_in)))
        } else { (leaves, enters) };
        let (swap_out, swap_in) = (swap_out as f64, swap_in as f64);
        let mids = ramp(progress, 0.33, 0.43) as f64;
        let (out_filter, in_filter) = (self.sweep, self.sweep_in);
        for (c, out) in out.iter_mut().enumerate() {
            let (mut from, mut to) = (self.from[c] as f64, self.to[c] as f64);
            let [swept, from_lows, to_lows, to_highs, swept_in] = &mut self.states[c];
            if let Some(f) = out_filter {
                from += (swept.run(f, from) - from) * sweep;
            }
            if let Some(f) = in_filter {
                to += (swept_in.run(f, to) - to) * sweep;
            }
            match blend.eq {
                EqBlend::None => {}
                EqBlend::Rise | EqBlend::EqSwap => {
                    let highs = to_highs.run(self.highs, to);
                    let no_lows = to_lows.run(self.no_lows, to);
                    let risen = highs + (no_lows - highs) * mids;
                    to += (risen - to) * (1. - swap_in);
                }
                _ => {
                    from += (from_lows.run(self.no_lows, from) - from) * swap_out;
                    to += (to_lows.run(self.no_lows, to) - to) * (1. - swap_in);
                }
            }
            // When the two tempi cannot lock, soften competing hats and
            // snares on the background side. Open the new deck before its kick.
            if echo && blend.glide_ms == 0 {
                let [old, new] = &mut self.background_states[c];
                from += (old.run(self.background, from) - from) * swap_out;
                to += (new.run(self.background, to) - to) * (1. - swap_in);
            }
            let mut heard = from as f32 * leaves + to as f32 * enters;
            let secs = self.rate;
            let fade_end = 1. - ramp(progress, 0.86, 1.);
            let fade_start = ramp(progress, 0., 0.08);
            let cut_end = 1. - ramp(progress, 1. - (0.008 * secs / length as f32).min(0.1), 1.);
            if blend.filter == FilterBlend::NoiseOutEnd {
                heard += self.noise_level * 0.045 * ramp(progress, 0.5, 0.94) * fade_end;
            }
            // Keep the delay lines warm. Enabling an effect must not wait for
            // another beat, or replay the tail of a previously disabled effect.
            {
                let buf = &mut self.echo[c];
                let len = buf.len();
                let samples = delay_ms * 0.001 * secs;
                let delay = (if echo { samples.round() } else { samples } as usize).clamp(1, len - 1);
                let pos = self.echo_at[c];
                let read = (pos + len - delay) % len;
                let wet = buf[read];
                buf[pos] = from as f32 * send + wet * blend.echo_feedback;
                self.echo_at[c] = (pos + 1) % len;
                let env = fade_start * if blend.echo_cut { cut_end } else { fade_end };
                heard += wet * blend.echo_amount * env;
            }
            {
                let delays = [0.0297, 0.0371, 0.0411];
                let mut wet = 0.;
                for (i, sec) in delays.into_iter().enumerate() {
                    let buf = &mut self.rev[c][i];
                    let len = buf.len();
                    let delay = ((sec * secs) as usize).clamp(1, len - 1);
                    let pos = self.rev_at[c][i];
                    let read = (pos + len - delay) % len;
                    let v = buf[read];
                    buf[pos] = from as f32 + v * 0.68;
                    self.rev_at[c][i] = (pos + 1) % len;
                    wet += v;
                }
                let tri = if blend.reverb_centre { (1. - (2. * progress - 1.).abs()).max(0.) } else { progress };
                let env = tri * fade_start * if blend.reverb_cut { cut_end } else { fade_end };
                heard += wet * 0.33 * blend.reverb_amount * env;
            }
            *out = heard;
        }
        if automatic {
            // Follow energy over beats, not individual drum hits. Ease the
            // correction away before the track returns to normal playback.
            let power = out.iter().map(|x| x * x).sum::<f32>() / out.len().max(1) as f32;
            self.mix_power += (power - self.mix_power) / (self.rate * 0.24);
            if progress < 0.15 {
                self.reference_power = self.mix_power;
            }
            if at % 128 == 0 && self.reference_power > 0.0001 {
                let target = (self.reference_power / self.mix_power.max(0.0001)).sqrt().clamp(0.7, 1.25);
                let tau = if target < self.mix_gain {
                    if blend.echo_handoff_ms != 0 { 0.075 } else { 0.18 }
                } else { 0.55 };
                self.mix_gain += (target - self.mix_gain) * (128. / (self.rate * tau)).min(1.);
            }
            let weight = ramp(progress, 0.15, 0.35) * (1. - ramp(progress, 0.72, 1.));
            let gain = 1. + (self.mix_gain - 1.) * weight;
            // Link channels to keep the stereo image stable when only one side peaks.
            // Causal half-sample estimate (12-tap Lanczos), no delay or allocation.
            // A short release avoids applying different gains at each zero crossing.
            let mut peak = self.linked_peak * self.peak_release;
            let mut raw_peak = 0f32;
            for (&sample, h) in out.iter().zip(&mut self.peak_history) {
                h.copy_within(1.., 0);
                h[11] = sample * gain;
                let half = 0.6289141 * (h[5]+h[6]) - 0.19091393 * (h[4]+h[7])
                    + 0.09388558 * (h[3]+h[8]) - 0.04790081 * (h[2]+h[9])
                    + 0.02121266 * (h[1]+h[10]) - 0.00519764 * (h[0]+h[11]);
                raw_peak = raw_peak.max(h[11].abs());
                peak = peak.max(half.abs());
            }
            peak = peak.max(raw_peak);
            self.linked_peak = peak;
            let gain = if peak > 0.9 {
                let limited = 1. - 0.01 / (peak - 0.8);
                let wet = ramp(progress, 0., 0.05) * (1. - ramp(progress, 0.95, 1.));
                // Release history at the handoff while still guarding the actual sample.
                let reduction = 1. + (limited / peak - 1.) * wet;
                gain * reduction.min(1. / raw_peak.max(1.))
            } else {
                gain
            };
            for sample in out {
                *sample *= gain;
            }
        }
    }
}

/// Where in a song the output is, counted in frames of the output at normal speed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tempo {
    pub(crate) from: u64,
    pub(crate) stretch: bool,
    speed: f64,
    hold: u64,
    glide: u64,
    elapsed: u64,
    correction: f64,
}

impl Tempo {
    pub(crate) fn normal(from: u64) -> Self {
        Self { from, speed: 1., hold: 0, glide: 1, stretch: false, elapsed: 0, correction: 0. }
    }
    /// Plays at `speed` for `hold` frames and then glides back to normal.
    pub(crate) fn matched(from: u64, speed: f32, hold: u64, rate: u32) -> Self {
        Self { from, speed: speed as f64, hold, glide: GLIDE_SECS * rate.max(1) as u64, stretch: false, elapsed: 0, correction: 0. }
    }
    pub(crate) fn transition(from: u64, blend: &Blend, length: u64, rate: u32) -> Self {
        let glide = u64::from(blend.glide_ms) * u64::from(rate) / 1000;
        if blend.direct_sync() && glide > 0 && blend.speed != 1. {
            return Self { from, speed: blend.speed as f64, hold: length, glide, stretch: true, elapsed: 0, correction: 0. };
        }
        let glide = glide.min(length);
        if glide == 0 || blend.speed == 1. {
            return Self::matched(from, blend.speed, length, rate);
        }
        Self { from, speed: blend.speed as f64, hold: length - glide, glide, stretch: true, elapsed: 0, correction: 0. }
    }
    /// Retiming an active transition must resume the original glide at its current phase.
    pub(crate) fn resume(mut self, at: u64) -> Self {
        let position = self.position(at);
        self.correction = position - (self.from + at) as f64;
        self.from = position.round() as u64;
        self.elapsed = at;
        self
    }
    pub(crate) fn speed(&self, played: u64) -> f64 {
        let played = self.elapsed + played;
        let glided = played.saturating_sub(self.hold).min(self.glide) as f64 / self.glide as f64;
        let t = if self.stretch { glided * glided * (3. - 2. * glided) } else { glided };
        1. + (self.speed - 1.) * (1. - t)
    }
    pub(crate) fn position(&self, played: u64) -> f64 {
        let base = (self.from + played) as f64;
        let played = self.elapsed + played;
        let glided = played.saturating_sub(self.hold).min(self.glide) as f64;
        let distance = if self.stretch { glide_distance(glided, self.glide) } else { glided * glided / (2 * self.glide) as f64 };
        let ahead = played.min(self.hold) as f64 + glided - distance;
        base + ((self.speed - 1.) * ahead - self.correction)
    }
    /// How many frames after `played` the song gets to `goal`, or `most` if it takes longer.
    pub(crate) fn frames_until(&self, played: u64, goal: f64, most: usize) -> usize {
        let (mut low, mut high) = (0, most);
        while low < high {
            let middle = (low + high) / 2;
            if self.position(played + middle as u64) < goal {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;
    const LENGTH: u64 = 2 * RATE as u64;

    fn blend(volume: VolumeBlend, eq: EqBlend, filter: FilterBlend) -> Blend {
        Blend { leave_ms: 0, enter_ms: 0, length_ms: 2000, speed: 1., volume, eq, filter, ..Default::default() }
    }
    /// A whole blend from a tone of one frequency into a tone of another. 0 Hz is silence.
    fn render(blend: Blend, from: f32, to: f32) -> Vec<f32> {
        let mut blender = Blender::new(RATE, 1);
        blender.begin();
        let tone = |hz: f32, n: u64| (n as f64 * std::f64::consts::TAU * hz as f64 / RATE as f64).sin() as f32 * 0.4;
        (0..LENGTH).map(|n| {
            (blender.from[0], blender.to[0]) = (tone(from, n), tone(to, n));
            let mut out = [0.];
            blender.mix(&blend, n, LENGTH, &mut out);
            out[0]
        }).collect()
    }
    /// Level around a moment of the blend, compared to that of a tone.
    fn level(heard: &[f32], progress: f32) -> f32 {
        let middle = (progress * heard.len() as f32) as usize;
        let part = &heard[middle.saturating_sub(1102)..(middle + 1103).min(heard.len())];
        (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32).sqrt() / (0.4 * FLAT_Q)
    }

    #[test]
    fn automatic_peak_control_preserves_stereo_balance() {
        let mut blender = Blender::new(RATE, 2);
        blender.begin();
        let b = Blend { glide_ms: 1000, ..Blend::default() };
        for at in [0, LENGTH / 50, LENGTH / 2, LENGTH - LENGTH / 50, LENGTH - 1] {
            blender.from.copy_from_slice(&[1., -0.25]);
            blender.to.copy_from_slice(&[1., -0.25]);
            let mut out = [0.; 2];
            blender.mix(&b, at, LENGTH, &mut out);
            assert!(out[0] <= 1. && out[0] > 0.8, "{at}: {out:?}");
            assert!((out[0] + 4. * out[1]).abs() < 1e-6, "{at}: {out:?}");
        }
    }
    #[test]
    fn resume_preserves_the_glide_clock() {
        for rate in [44100, 48000] {
            for speed in [0.91, 1.09] {
                let b = Blend { speed, glide_ms: 4000, ..Blend::default() };
                let second = rate as u64;
                let full = Tempo::transition(100, &b, 8 * second, rate);
                for at in [second, 4 * second, 6 * second + 19, 8 * second - 1] {
                    let resumed = full.resume(at);
                    for dt in [0, 100, second, 8 * second] {
                        assert_eq!(resumed.speed(dt), full.speed(at + dt));
                        assert!((resumed.position(dt) - full.position(at + dt)).abs() <= 0.501);
                    }
                }
            }
        }
    }
    #[test]
    fn hand_drawn_curves_keep_the_style_shape_and_move_from_it() {
        let base = |x: f32| 1. - x;
        let untouched = Curve::from_points(&[(0., 1.), (1., 0.)]);
        for i in 0..=10 {
            let x = i as f32 / 10.;
            assert!((untouched.sample(x, base) - base(x)).abs() < 1e-5);
        }
        let bent = Curve::from_points(&[(0., 1.), (0.5, 0.2), (1., 0.)]);
        assert!((bent.sample(0., base) - 1.).abs() < 1e-5);
        assert!((bent.sample(0.5, base) - 0.2).abs() < 1e-5);
        assert!(bent.sample(0.75, base) < base(0.75));

        let neutral = blend(VolumeBlend::Linear, EqBlend::None, FilterBlend::None);
        let loud_out = Blend { volume_out: Curve::from_points(&[(0., 1.), (1., 0.9)]), ..neutral };
        let base_end = level(&render(neutral, 440., 0.), 0.9);
        let loud_end = level(&render(loud_out, 440., 0.), 0.9);
        assert!(loud_end > base_end * 2., "{loud_end} vs {base_end}");
        let quiet_in = Blend { volume_in: Curve::from_points(&[(0., 0.), (1., 0.)]), ..neutral };
        assert!(level(&render(quiet_in, 0., 440.), 0.8) < 0.1);
    }

    #[test]
    fn looping_replays_the_first_phrase_in_both_channels() {
        let mut b = Blend { loop_ms: 100, ..Default::default() };
        let mut phrase = Phrase::new(1000, 2, 800);
        for at in 0..800 {
            let mut frame = [at as f32, -(at as f32)];
            phrase.apply(&b, at, 800, &mut frame);
            if at % 100 >= 4 {
                let expected = (at % 100) as f32;
                assert_eq!(frame, [expected, -expected]);
            }
        }
        b.halve_loop = true;
        assert_eq!(b.loop_position(475, 100, 800), 25);
        assert_eq!(b.loop_position(633, 100, 800), 8);
    }

    #[test]
    fn effects_and_combined_filters_have_distinct_audible_paths() {
        let base = blend(VolumeBlend::Smooth, EqBlend::None, FilterBlend::None);
        let noise = render(Blend { filter: FilterBlend::NoiseOutEnd, ..base }, 0., 0.);
        assert_eq!(level(&noise, 0.3), 0.);
        assert!(level(&noise, 0.85) > 0.005);
        let delay = Blend { echo_amount: 0.5, echo_ms: 250, ..base };
        let echo = Blend { echo_feedback: 0.38, ..delay };
        assert!(level(&render(echo, 440., 0.), 0.75) > level(&render(delay, 440., 0.), 0.75));
        let rev = Blend { reverb_amount: 0.4, ..base };
        let cut = render(Blend { reverb_cut: true, ..rev }, 440., 0.);
        let out = render(rev, 440., 0.);
        assert!(level(&cut, 0.975) > level(&out, 0.975));
        let lp = Blend { filter: FilterBlend::HighPassInLowPass, ..base };
        let hp = Blend { filter: FilterBlend::LowPassInHighPass, ..base };
        assert!(level(&render(lp, 80., 0.), 0.8) > level(&render(hp, 80., 0.), 0.8));
        assert!(level(&render(hp, 0., 80.), 0.2) > level(&render(lp, 0., 80.), 0.2));
    }

    #[test]
    fn equal_power_keeps_the_level() {
        let heard = render(blend(VolumeBlend::Smooth, EqBlend::None, FilterBlend::None), 400., 1000.);
        for step in 1..20 {
            let level = level(&heard, step as f32 / 20.);
            assert!((level - 1.).abs() < 0.03, "{level} at {step}/20");
        }
    }

    #[test]
    fn overlap_keeps_both_loud_and_cut_only_ever_one() {
        for (volume, before, middle, after) in [
            (VolumeBlend::Linear, (0.6, 0.4), (0.5, 0.5), (0.4, 0.6)),
            (VolumeBlend::Overlap, (1., 1.), (1., 1.), (1., 1.)),
            (VolumeBlend::Cut, (1., 0.), (0.5, 0.5), (0., 1.)),
        ] {
            for (progress, expected) in [(0., (1., 0.)), (0.4, before), (0.5, middle), (0.6, after), (1., (0., 1.))] {
                let (leaves, enters) = volume.gains(progress, 0.001);
                assert!((leaves - expected.0).abs() < 1e-5 && (enters - expected.1).abs() < 1e-5, "{volume:?} at {progress}");
            }
        }
    }

    #[test]
    fn direct_sync_holds_every_beat_then_releases_without_pitch_shift() {
        for speed in [0.8, 1.25] {
            let plan = Blend { bars: 4, length_ms: 8000, glide_ms: 5000, speed, ..Blend::default() };
            let b = plan.fit(60_000, 60_000).unwrap();
            assert_eq!(b.speed, speed);
            for rate in [44100, 48000] {
                let t = Tempo::transition(0, &b, 8 * rate as u64, rate);
                assert!(t.stretch);
                for beat in 0..=16 {
                    let at = beat * rate as u64 / 2;
                    assert!((t.position(at) - at as f64 * speed as f64).abs() < 0.001);
                }
                assert!((t.position(8 * rate as u64) - b.incoming_ms() * rate as f64 / 1000.).abs() < 0.001);
                assert_eq!(t.speed(13 * rate as u64), 1.);
            }
        }
    }
    #[test]
    fn echo_glide_is_preserved_by_fit_and_returns_to_normal() {
        for speed in [0.8, 1.25] {
            let b = Blend { echo_handoff_ms: 2000, glide_ms: 2000, length_ms: 4000,
                echo_ms: (500. * speed) as u32, speed, ..Blend::default() };
            let b = b.fit(20000, 20000).unwrap();
            assert_eq!(b.speed, speed);
            for rate in [44100, 48000] {
                let t = Tempo::transition(0, &b, 4 * rate as u64, rate);
                assert!(t.stretch);
                for i in 1..=4 {
                    let at = i * rate as u64 / 2;
                    let want = (i * rate as u64 * b.echo_ms as u64) as f64 / 1000.;
                    assert!((t.position(at) - want).abs() < 0.1);
                }
                assert_eq!(t.speed(4 * rate as u64), 1.);
                assert_eq!(b.intro_stem_ms(), 5 * b.echo_ms as u64);
            }
        }
    }
    #[test]
    fn free_echo_repeats_on_new_grid_and_keeps_upper_mids_audible() {
        let b = Blend {
            echo_handoff_ms: 1000, outgoing_beat_ms: 375, echo_ms: 500,
            echo_amount: 0.17, echo_feedback: 0.30,
            ..blend(VolumeBlend::Smooth, EqBlend::BassSwap, FilterBlend::None)
        };
        let old = render(b, 1600., 0.);
        let new = render(b, 0., 1600.);
        assert!(level(&new, 0.25) > 0.38 && level(&old, 0.75) > 0.35);
        assert!(level(&new, 0.01) < 0.02 && level(&old, 0.99) < 0.02);
        let mut m = Blender::new(RATE, 1);
        m.begin();
        let mut peaks = [0f32; 2];
        for i in 0..LENGTH {
            m.from[0] = if i == LENGTH / 2 { 0.5 } else { 0. };
            let mut out = [0.];
            m.mix(&b, i, LENGTH, &mut out);
            for (p, ms) in peaks.iter_mut().zip([1375, 1500]) {
                if i.abs_diff(ms * RATE as u64 / 1000) < 200 { *p = p.max(out[0].abs()); }
            }
        }
        assert!(peaks[0] < 0.0001 && peaks[1] > 0.001, "{peaks:?}");
    }

    #[test]
    fn echo_overlaps_sustained_notes_without_overlapping_kicks() {
        for speed in [1., 1.25, 0.8] {
            let b = Blend {
                echo_handoff_ms: 1000, echo_ms: (250. * speed) as u32,
                glide_ms: if speed == 1. { 0 } else { 1000 }, speed, echo_amount: 0.13,
                ..blend(VolumeBlend::Smooth, EqBlend::BassSwap, FilterBlend::None)
            };
            let outgoing = render(b, 440., 0.);
            let incoming = render(b, 0., 440.);
            let bass_a = render(b, 65., 0.);
            let bass_b = render(b, 0., 65.);
            let overlap = (1..100).filter(|i| {
                let t = *i as f32 / 100.;
                level(&outgoing, t) > 0.20 && level(&incoming, t) > 0.20
            }).count();
            eprintln!("echo x{speed}: overlap {overlap}%, incoming at 30% {:.2}, outgoing at 70% {:.2}",
                level(&incoming, 0.30), level(&outgoing, 0.70));
            assert!(overlap >= 50);
            assert!(level(&incoming, 0.30) > 0.30 && level(&outgoing, 0.70) > 0.25);
            assert!(level(&bass_b, 0.375) < 0.10 && level(&bass_a, 0.625) < 0.10);
            assert!(level(&bass_a, 0.375) > 0.60 && level(&bass_b, 0.625) > 0.60);
            assert!(level(&incoming, 0.05) < 0.08 && level(&outgoing, 0.95) < 0.08);
        }
    }

    #[test]
    fn synced_stem_and_incoming_deck_share_the_eased_clock() {
        let rate = 44100;
        let length = 8 * u64::from(rate);
        let phrase = Phrase::new(rate, 2, length);
        for speed in [0.91, 1.09] {
            let b = Blend { length_ms: 8000, loop_ms: 4000, glide_ms: 6000, speed, ..Default::default() };
            let tempo = Tempo::transition(0, &b, length, rate);
            for i in [1, 2, 3, 5, 6, 7, 8] {
                let at = i * length / 8;
                let clock = phrase.clock(&b, at, length);
                assert!((clock * speed as f64 - tempo.position(at)).abs() < 0.001);
            }
            assert!((tempo.position(length) - b.incoming_ms() * 44.1).abs() < 0.001);
            assert_eq!(tempo.speed(length), 1.);
        }
    }

    #[test]
    fn prepared_outro_keeps_the_final_notes_instead_of_looping() {
        let mut phrase = Phrase::new(48000, 2, 96000);
        let blend = Blend { loop_ms: 500, speed: 1., ..Default::default() };
        let mut backing = vec![0.25; 44100 * 4];
        backing[44100 * 2..].fill(0.5);
        for at in 0..96000 {
            let mut frame = [1., -1.];
            phrase.apply_backing(&blend, at, 96000, &mut frame, Some(&backing));
            if at == 0 { assert_eq!(frame, [1., -1.]); }
            if at == 12000 { assert!((frame[0] - 0.625).abs() < 0.001); }
            if at >= 48000 {
                assert_eq!(frame, [0.5, 0.5]);
            } else if (24000..47998).contains(&at) {
                assert!(frame.iter().all(|v| (v - 0.25).abs() < 1e-6), "frame {at}: {frame:?}");
            }
        }
    }

    #[test]
    fn bass_swap_moves_the_lows_in_the_middle() {
        let swap = blend(VolumeBlend::Overlap, EqBlend::BassSwap, FilterBlend::None);
        let (leaves, enters) = (render(swap, 50., 0.), render(swap, 0., 50.));
        assert!(level(&leaves, 0.45) > 0.97 && level(&enters, 0.45) < 0.1);
        assert!(level(&leaves, 0.63) < 0.1 && level(&enters, 0.63) > 0.97);
        let (leaves, enters) = (render(swap, 3000., 0.), render(swap, 0., 3000.));
        assert!([&leaves, &enters].iter().all(|heard| level(heard, 0.4) > 0.97 && level(heard, 0.63) > 0.97), "the rest stays");
    }

    #[test]
    fn rise_brings_highs_then_mids_then_lows() {
        let rise = blend(VolumeBlend::Overlap, EqBlend::Rise, FilterBlend::None);
        for (hz, early, middle) in [(8000., true, true), (800., false, true), (50., false, false)] {
            let heard = render(rise, 0., hz);
            assert_eq!(level(&heard, 0.32) > 0.9, early, "{hz} Hz in the first third");
            assert_eq!(level(&heard, 0.55) > 0.9, middle, "{hz} Hz in the middle");
            assert!(level(&heard, 0.9) > 0.97, "{hz} Hz at the end");
        }
    }

    #[test]
    fn the_filters_close_on_the_outgoing_song_only() {
        for (filter, gone, stays) in [(FilterBlend::LowPass, 6000., 60.), (FilterBlend::HighPass, 60., 12_000.)] {
            let filter = blend(VolumeBlend::Overlap, EqBlend::None, filter);
            let heard = render(filter, gone, 0.);
            assert!(level(&heard, 0.03) > 0.9, "open at first");
            assert!(level(&heard, 0.65) < 0.35 * level(&heard, 0.03));
            assert!(level(&render(filter, stays, 0.), 0.65) > 0.9);
            assert!(level(&render(filter, 0., gone), 0.65) > 0.99);
        }
    }

    #[test]
    fn no_way_to_blend_clicks() {
        for volume in VolumeBlend::ALL {
            for eq in EqBlend::ALL {
                for filter in FilterBlend::ALL {
                    let heard = render(blend(volume, eq, filter), 110., 220.);
                    let jump = heard.windows(2).map(|w| (w[1] - w[0]).abs()).fold(heard[0].abs(), f32::max);
                    assert!(jump < 0.03, "{volume:?} {eq:?} {filter:?}: a jump of {jump}, and the tones make steps of 0.019");
                }
            }
        }
    }

    #[test]
    fn nonsense_is_brought_into_line() {
        let wild = Blend { leave_ms: 9000, enter_ms: 90_000, length_ms: 5000, speed: 2., ..blend(Default::default(), Default::default(), Default::default()) };
        let fit = wild.fit(10_000, 20_000).unwrap();
        assert_eq!((fit.leave_ms, fit.enter_ms, fit.length_ms, fit.speed), (9000, 19_000, 1000, 1.));
        assert_eq!(Blend { speed: f32::NAN, ..wild }.fit(10_000, 20_000).unwrap().speed, 1.);
        assert_eq!(Blend { speed: 0.9, ..wild }.fit(10_000, 20_000).unwrap().speed, 0.9);
        assert_eq!(wild.fit(9249, 20_000), None);
        assert_eq!(wild.fit(8000, 20_000), None);
        assert_eq!(Blend { length_ms: 249, ..wild }.fit(10_000, 20_000), None);
        assert_eq!(wild.fit(10_000, 0), None);
    }

    #[test]
    fn loop_probe_preserves_an_already_continuous_wave() {
        let mut phrase = Phrase::new(48000, 2, 4800);
        let b = Blend { loop_ms: 100, glide_ms: 100, speed: 1., ..Blend::default() };
        let mut error = 0f32;
        for at in 0..9600 {
            let x = (std::f64::consts::TAU * 440. * at as f64 / 48000.).sin() as f32;
            let mut frame = [x, -x];
            phrase.apply(&b, at, 9600, &mut frame);
            error = error.max((frame[0] - x).abs());
            assert_eq!(frame[0], -frame[1]);
        }
        eprintln!("continuous loop max error {error}");
        assert!(error < 0.001);
    }

    #[test]
    fn peak_probe_correlated_decks() {
        // Independent 4x reconstruction with a 32-tap Lanczos kernel.
        let sinc = |x: f64| if x == 0. { 1. } else { x.sin() / x };
        for rate in [44100, 48000] {
            let length = rate as u64 * 2;
            let mut blender = Blender::new(rate, 2);
            blender.begin();
            let b = Blend { glide_ms: 1000, ..Blend::default() };
            let mut audio = Vec::new();
            for at in 0..length {
                let x = 0.94 * (std::f64::consts::TAU * (at as f64 + 0.5) / 4.).sin() as f32;
                blender.from.copy_from_slice(&[x, -x]);
                blender.to.copy_from_slice(&[x, -x]);
                let mut out = [0.; 2];
                blender.mix(&b, at, length, &mut out);
                assert!(out[0].is_finite() && out[0].abs() <= 1.);
                audio.push(out[0]);
            }
            let mut peak = 0f64;
            for step in 0..4 {
                let weights: Vec<_> = (-15..=16).map(|k| {
                    let x = std::f64::consts::PI * (k as f64 - step as f64 / 4.);
                    sinc(x) * sinc(x / 16.)
                }).collect();
                for samples in audio.windows(32) {
                    let y: f64 = samples.iter().zip(&weights).map(|(x,w)| *x as f64 * w).sum();
                    peak = peak.max(y.abs());
                }
            }
            eprintln!("{rate} reconstructed peak {peak:.5}");
            assert!(peak <= 1.);
        }
    }
    #[test]
    fn the_position_is_the_sum_of_the_speeds() {
        let tempo = Tempo::matched(1000, 1.05, 3000, 100);
        let mut position = 1000.;
        for played in 0..5000 {
            assert!((tempo.position(played) - position).abs() < 0.05, "{played}");
            position += tempo.speed(played);
        }
        assert_eq!(tempo.speed(3800), 1.);
        assert_eq!(tempo.frames_until(10, tempo.position(700), 1000), 690);
        assert_eq!(tempo.frames_until(10, tempo.position(700), 100), 100);
    }
}
