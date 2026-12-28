//! Short, stereo-linked waveform similarity overlap-add on the decoder thread.
//! Each hop targets the integrated beat clock, never the previous match, so
//! local waveform alignment cannot accumulate drift over a long transition.
use super::Tempo;

pub(super) struct Stretch {
    channels: usize,
    hop: usize,
    overlap: usize,
    search: usize,
    rate_ratio: f64,
    emitted: u64,
    discarded: usize,
    input: Vec<f32>,
    tail: Vec<f32>,
}

impl Stretch {
    pub(super) fn new(rate: u32, output_rate: u32, channels: usize) -> Self {
        let ms = |n: usize| (rate as usize * n / 1000).max(1);
        Self {
            channels,
            hop: ms(32),
            overlap: ms(10),
            search: ms(6),
            rate_ratio: rate as f64 / output_rate as f64,
            emitted: 0,
            discarded: 0,
            input: Vec::with_capacity(ms(96) * channels),
            tail: Vec::with_capacity(ms(10) * channels),
        }
    }

    fn best(&self, target: usize) -> usize {
        if self.tail.is_empty() {
            return target;
        }
        let lo = target.saturating_sub(self.search);
        let hi = target + self.search;
        let score = |start: usize| {
            let mut err = 0.;
            let mut energy = 1e-8;
            // One common splice for the entire frame. A silent left channel
            // must not force a blind cut on an active right channel.
            let step = (self.overlap / 64).max(1);
            for i in (0..self.overlap).step_by(step) {
                for c in 0..self.channels {
                    let x = self.tail[i * self.channels + c];
                    let y = self.input[(start + i) * self.channels + c];
                    err += (x - y) * (x - y);
                    energy += x * x + y * y;
                }
            }
            err / energy + 0.02 * start.abs_diff(target) as f32 / self.search as f32
        };
        let mut pick = target;
        let mut cost = score(target);
        let stride = (self.search / 64).max(1);
        for i in (lo..=hi).step_by(stride) {
            let next = score(i);
            if next < cost {
                (cost, pick) = (next, i);
            }
        }
        for i in pick.saturating_sub(stride).max(lo)..=(pick + stride).min(hi) {
            let next = score(i);
            if next < cost {
                (cost, pick) = (next, i);
            }
        }
        pick
    }

    /// Returns true once the tempo is back to normal. Pass through subsequent packets.
    pub(super) fn push(
        &mut self,
        data: &[f32],
        tempo: Tempo,
        out: &mut Vec<f32>,
        eof: bool,
    ) -> bool {
        self.push_mapped(data, out, eof, |played| {
            (tempo.position(played) - tempo.from as f64, tempo.speed(played) == 1.)
        })
    }

    // The prepared outgoing stem follows the same beat clock as the live
    // incoming decoder. Keep its original pitch while the two tempos converge.
    pub(super) fn outro(data: &[f32], tempo: Tempo, speed: f32, frames: usize) -> Vec<f32> {
        let mut warp = Self::new(44100, 44100, 2);
        let mut out = Vec::with_capacity(frames * 2);
        let clock = |played| (tempo.position(played) / speed as f64, false);
        for chunk in data.chunks(4096) {
            warp.push_mapped(chunk, &mut out, false, clock);
        }
        warp.push_mapped(&[], &mut out, true, clock);
        out.resize(frames * 2, 0.);
        out
    }

    fn push_mapped(
        &mut self, data: &[f32], out: &mut Vec<f32>, eof: bool,
        clock: impl Fn(u64) -> (f64, bool),
    ) -> bool {
        self.input.extend_from_slice(data);
        let channels = self.channels;
        loop {
            let played = (self.emitted as f64 / self.rate_ratio).round() as u64;
            let (position, finished) = clock(played);
            let source = (position * self.rate_ratio).round() as usize;
            let target = source.saturating_sub(self.discarded);
            let frames = self.input.len() / channels;
            // At larger tempo changes, halve the distance between splice decisions.
            // Keep normal AutoMix at its original cost and keep the overlap intact.
            let ahead = played + (self.hop as f64 / self.rate_ratio).round() as u64;
            let advance = (clock(ahead).0 - position) * self.rate_ratio;
            let hop = if (advance - self.hop as f64).abs() > 0.105 * self.hop as f64 {
                (self.hop / 2).max(self.overlap)
            } else { self.hop };
            let enough = target + self.search + hop + self.overlap <= frames;
            if !enough && !eof {
                return false;
            }
            let start = if enough {
                self.best(target)
            } else {
                target.min(frames)
            };
            let last = !enough || finished;
            let count = if last { frames - start } else { hop };
            let offset = out.len();
            out.extend_from_slice(&self.input[start * channels..(start + count) * channels]);
            for (i, (x, y)) in out[offset..].iter_mut().zip(&self.tail).enumerate() {
                let t = (i / channels) as f32 / self.overlap as f32;
                *x = *y + (*x - *y) * t * t * (3. - 2. * t);
            }
            if last {
                return true;
            }
            let end = start + count;
            self.tail.clear();
            self.tail
                .extend_from_slice(&self.input[end * channels..(end + self.overlap) * channels]);
            self.emitted += count as u64;
            let discard = end.saturating_sub(self.search * 3);
            self.input.drain(..discard * channels);
            self.discarded += discard;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Blend;
    #[test]
    fn outgoing_melody_keeps_pitch_when_the_beat_accelerates() {
        let tone: Vec<_> = (0..44100 * 6).flat_map(|i| {
            let x = (std::f32::consts::TAU * 440. * i as f32 / 44100.).sin();
            [x, -x]
        }).collect();
        for speed in [0.91, 1.09] {
            let b = Blend { glide_ms: 3000, speed, length_ms: 4000, ..Default::default() };
            let tempo = Tempo::transition(0, &b, 176400, 44100);
            let mixed = Stretch::outro(&tone, tempo, speed, 176400);
            let cycles = (132301..176400).filter(|i| mixed[i*2-2] < 0. && mixed[i*2] >= 0.).count();
            assert!(cycles.abs_diff(440) <= 3, "{cycles}");
            assert!(mixed.chunks_exact(2).all(|x| x[0] == -x[1]));
        }
    }

    #[test]
    fn right_only_tone_keeps_pitch() {
        for rate in [44100u32, 48000] {
            let tone: Vec<_> = (0..rate * 6).flat_map(|i| {
                let x = (std::f64::consts::TAU * 440. * i as f64 / rate as f64).sin() as f32;
                [0., x]
            }).collect();
            for speed in [0.8, 0.91, 1.09, 1.25] {
                let b = Blend { glide_ms: 3000, speed, length_ms: 4000, ..Default::default() };
                let tempo = Tempo::transition(0, &b, 4 * rate as u64, rate);
                let mut warp = Stretch::new(rate, rate, 2);
                let mut out = vec![];
                assert!(warp.push(&tone, tempo, &mut out, true));
                let crossings: Vec<_> = (1..3 * rate as usize)
                    .filter(|&i| out[2*i-1] < 0. && out[2*i+1] >= 0.).collect();
                let hz = (crossings.len()-1) as f64 * rate as f64 /
                    (crossings.last().unwrap() - crossings[0]) as f64;
                let cents = 1200. * (hz/440.).log2();
                eprintln!("{rate} x{speed} pitch {cents:.3} cents");
                assert!(cents.abs() <= 5.);
            }
        }
    }
    #[test]
    fn sixteen_bars_stay_on_the_output_clock() {
        for rate in [44100, 48000] {
            for speed in [0.8, 0.96, 1.04, 1.25] {
                let b = Blend { glide_ms: 16000, speed, length_ms: 32000, ..Default::default() };
                let length = rate as u64 * 32;
                let tempo = Tempo::transition(0, &b, length, rate);
                let spacing = rate as f64 * 0.5 * speed as f64;
                let data: Vec<f32> = (0..rate * 42).map(|i| {
                    let dt = ((i as f64 / spacing).round() * spacing - i as f64) / rate as f64;
                    (-12000. * dt * dt).exp() as f32
                }).collect();
                let mut out = Vec::new();
                let mut warp = Stretch::new(rate, rate, 1);
                let mut done = false;
                for chunk in data.chunks(2048) {
                    if done { out.extend_from_slice(chunk); }
                    else { done = warp.push(chunk, tempo, &mut out, false); }
                }
                let mut worst = 0.;
                let mut errors = Vec::new();
                for i in 1..=64 {
                    let expected = tempo.frames_until(0, i as f64 * spacing, out.len());
                    let radius = rate as usize / 40;
                    let actual = (expected-radius..=expected+radius)
                        .max_by(|&a, &b| out[a].total_cmp(&out[b])).unwrap();
                    assert!(out[actual] > 0.35);
                    let error = (actual as f64 - expected as f64) * 1000. / rate as f64;
                    worst = f64::max(worst, error.abs());
                    errors.push(error);
                }
                let drift = (errors[63] - errors[0]).abs();
                eprintln!("{rate} x{speed} worst {worst:.2} ms, drift {drift:.2} ms");
                assert!(worst <= 15. && drift <= 30.);
            }
        }
    }
    #[test]
    fn changes_tempo_without_transposing_the_stereo_tone() {
        let rate = 24000;
        for speed in [0.91, 1.09] {
            let blend = Blend {
                glide_ms: 1000,
                speed,
                length_ms: 2000,
                ..Default::default()
            };
            let tempo = Tempo::transition(0, &blend, 48000, rate);
            let mut warp = Stretch::new(rate, rate, 2);
            let mut out = vec![];
            let data: Vec<_> = (0..72000)
                .flat_map(|i| {
                    let x = (std::f32::consts::TAU * 440. * i as f32 / rate as f32).sin();
                    [x, -x]
                })
                .collect();
            let mut done = false;
            for samples in data.chunks(1024) {
                if done {
                    out.extend_from_slice(samples);
                } else {
                    done = warp.push(samples, tempo, &mut out, false);
                }
            }
            assert!(done);
            assert!(out.chunks_exact(2).all(|p| p[0] == -p[1]));
            let cycles = (1..24000)
                .filter(|i| out[i * 2 - 2] < 0. && out[i * 2] >= 0.)
                .count();
            assert!(cycles.abs_diff(440) <= 2, "{cycles}");
            assert!((out.len() / 2 + (blend.incoming_ms() * 24.) as usize).abs_diff(120000) < 160);
        }
    }
}
