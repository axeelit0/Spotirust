//! Conservative local pulse estimation for AutoMix when the service has no beat grid.
//! Read only one edge on a decoder worker. Keep 10 ms onset values, never the PCM.
use crate::StreamDecoder;

impl StreamDecoder {
    /// Downmix one edge for offline rhythm analysis. Keep the original sample
    /// rate so the analyzer can resample with its own anti-aliasing filter.
    pub fn rhythm_pcm(&mut self, start_ms: u64) -> Option<Vec<u8>> {
        let rate = self.rate as u64;
        if !(8000..=192000).contains(&rate) || !self.seek(start_ms * rate / 1000).ok()? {
            return None;
        }
        let limit = rate as usize * 40 * 4;
        let mut bytes = Vec::with_capacity(limit);
        loop {
            for frame in self.samples().chunks_exact(self.channels) {
                let mono = frame.iter().sum::<f32>() / self.channels as f32;
                bytes.extend_from_slice(&mono.to_le_bytes());
                if bytes.len() == limit {
                    return Some(bytes);
                }
            }
            if !self.advance().ok()? {
                return Some(bytes);
            }
        }
    }

    pub fn edge_beats(&mut self, duration_ms: u64, intro: bool) -> Option<Vec<(u32, bool)>> {
        self.edge_rhythm(duration_ms, intro).map(|(beats, _)| beats)
    }

    /// Reuse the detector pass for 100 ms bass and broad-band energy bins.
    pub fn edge_rhythm(
        &mut self,
        duration_ms: u64,
        intro: bool,
    ) -> Option<(Vec<(u32, bool)>, Vec<[u8; 3]>)> {
        let start = if intro {
            0
        } else {
            duration_ms.saturating_sub(18_000)
        };
        let rate = self.rate as u64;
        if rate < 8000 || !self.seek(start * rate / 1000).ok()? {
            return None;
        }
        let mut envelope = Vec::with_capacity(1800);
        let mut levels = Vec::with_capacity(180);
        let mut band = [0f32; 2];
        let mut n = 0u64;
        let mut lows = vec![0f32; self.channels];
        let (mut energy, mut previous) = (0f32, 0f32);
        let alpha = 1. - (-std::f32::consts::TAU * 160. / rate as f32).exp();
        'read: loop {
            for frame in self.samples().chunks_exact(self.channels) {
                // Combine magnitudes after filtering so opposite stereo phases cannot cancel.
                for (low, &x) in lows.iter_mut().zip(frame) {
                    *low += alpha * (x - *low);
                    band[0] += *low * *low;
                    band[1] += x * x;
                    energy += low.abs() + 0.18 * x.abs();
                }
                n += 1;
                if n * 100 >= (envelope.len() as u64 + 1) * rate {
                    envelope.push((energy - previous).max(0.));
                    previous = energy;
                    energy = 0.;
                    if envelope.len() % 10 == 0 {
                        levels.push(band.map(f32::sqrt));
                        band = [0.; 2];
                    }
                    if envelope.len() == 1800 {
                        break 'read;
                    }
                }
            }
            if !self.advance().ok()? {
                break;
            }
        }
        let Pulse {
            phase,
            period,
            meter,
            first_hit,
            last_hit,
        } = pulse(&envelope)?;
        let origin = start as f64 + phase * 10.;
        let beat_ms = period * 10.;
        // Never project a steady tempo into an unobserved part of the track.
        // Keep the 20 ms voting tolerance plus one quantization bin at the edges.
        let min = start + first_hit.saturating_sub(3) * 10;
        let max = duration_ms.min(start + (last_hit + 3).min(envelope.len() as u64) * 10);
        let first = ((min as f64 - origin) / beat_ms).ceil() as i32;
        let last = ((max as f64 - origin) / beat_ms).floor() as i32;
        let beats = (first..=last)
            .map(|i| ((origin + i as f64 * beat_ms).round() as u32, i % meter == 0))
            .collect();
        // Keep unknown bins neutral and cap allocations for unusually long files.
        let mut wave = Vec::new();
        if duration_ms <= 3_600_000 {
            wave.resize(duration_ms.div_ceil(100) as usize, [128; 3]);
            let maximum = [0, 1].map(|i| levels.iter().map(|v| v[i]).fold(1e-6f32, f32::max));
            for (dst, level) in wave.iter_mut().skip((start / 100) as usize).zip(levels) {
                *dst = [
                    (level[0] * 240. / maximum[0]) as u8,
                    (level[1] * 240. / maximum[1]) as u8,
                    0,
                ];
            }
        }
        Some((beats, wave))
    }
}

struct Pulse {
    phase: f64,
    period: f64,
    meter: i32,
    first_hit: u64,
    last_hit: u64,
}

fn pulse(onsets: &[f32]) -> Option<Pulse> {
    if onsets.len() < 600 {
        return None;
    }
    let peak = onsets.iter().copied().fold(0., f32::max);
    if peak < 0.02 {
        return None;
    }
    let mut peaks = Vec::new();
    for i in 2..onsets.len() - 2 {
        let x = onsets[i];
        if x > peak * 0.12 && onsets[i - 2..i + 3].iter().all(|&y| y <= x) {
            peaks.push((i as f64, (x / peak).sqrt()));
        }
    }
    if peaks.len() < 8 {
        return None;
    }
    // Vote for periodic onsets in the 60–200 BPM range. Check phase coherence
    // across the entire sample rather than trusting one pair of adjacent attacks.
    let mut best = (0f32, 0., 0.);
    // The final regression refines the coarser bins at slow tempos.
    for step in (300..=833).chain((834..=1000).step_by(2)) {
        let period = step as f64 / 10.;
        let mut votes = [0f32; 100];
        let count = period.round() as usize;
        for &(i, strength) in &peaks {
            let bin = ((i / period).fract() * count as f64).round() as usize % count;
            votes[bin] += strength;
        }
        for bin in 0..count {
            let sum =
                votes[bin] + 0.8 * (votes[(bin + 1) % count] + votes[(bin + count - 1) % count]);
            let score = sum * (period as f32).sqrt();
            if score > best.0 {
                best = (score, bin as f64 * period / count as f64, period);
            }
        }
    }
    let (score, phase, period) = best;
    // Dense random peaks can fill most beats by chance. Compare the winning
    // bin with the mean vote using the same 1 + 0.8 + 0.8 smoothing weights.
    let expected = 2.6 * peaks.iter().map(|p| p.1).sum::<f32>() / period.round() as f32;
    if score < 3.5 * expected * (period as f32).sqrt() {
        return None;
    }
    // Fit the clock to the attacks, not to the quantized voting bins.
    let mut accents = [[0f64; 4]; 2];
    let mut counts = [[0u32; 4]; 2];
    let (mut sx, mut sy, mut sxx, mut sxy) = (0., 0., 0., 0.);
    let mut hits = 0.;
    let mut last = i32::MIN;
    let (mut first_hit, mut last_hit) = (u64::MAX, 0);
    for (i, strength) in peaks {
        let beat = ((i - phase) / period).round() as i32;
        let x = beat as f64;
        if (phase + x * period - i).abs() <= 2. && beat != last {
            first_hit = first_hit.min(i as u64);
            last_hit = i as u64;
            hits += 1.;
            sx += x;
            sy += i;
            sxx += x * x;
            sxy += x * i;
            for (row, meter) in [4, 3].into_iter().enumerate() {
                let col = beat.rem_euclid(meter) as usize;
                accents[row][col] += strength as f64;
                counts[row][col] += 1;
            }
            last = beat;
        }
    }
    if hits < 8. || hits * period < onsets.len() as f64 * 0.58 {
        return None;
    }
    let period = (hits * sxy - sx * sy) / (hits * sxx - sx * sx);
    let phase = (sy - period * sx) / hits;
    let score = |row: usize, meter: usize| {
        let mut levels = [0.; 4];
        for (i, level) in levels[..meter].iter_mut().enumerate() {
            *level = accents[row][i] / counts[row][i].max(1) as f64;
        }
        let down = (0..meter).max_by(|&a, &b| levels[a].total_cmp(&levels[b]))?;
        let mean = levels[..meter].iter().sum::<f64>() / meter as f64;
        Some((levels[down] - mean, down))
    };
    let (four, down) = score(0, 4)?;
    let (three, alt) = score(1, 3)?;
    let (meter, down) = if hits >= 15. && three > four * 1.4 + 0.08 {
        (3, alt)
    } else {
        (4, down)
    };
    Some(Pulse {
        phase: phase + down as f64 * period,
        period,
        meter,
        first_hit,
        last_hit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_subdivisions_and_rejects_drift() {
        let mut syncopated = [0.; 1800];
        let mut drifting = [0.; 1800];
        for i in 0..36 {
            syncopated[7 + 50 * i] = if i % 4 == 0 { 1. } else { 0.7 };
            syncopated[32 + 50 * i] = 0.2;
            drifting[7 + 40 * i + i * i / 4] = 1.;
        }
        let clock = pulse(&syncopated).unwrap();
        assert!((clock.period - 50.).abs() < 0.1);
        assert!(pulse(&drifting).is_none());
    }
    #[test]
    fn rejects_random_attacks() {
        let mut seed = 42u32;
        for _ in 0..8 {
            let onsets: Vec<_> = (0..1800)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed as f32 / u32::MAX as f32 - 0.5).max(0.)
                })
                .collect();
            assert!(pulse(&onsets).is_none());
        }
    }
    #[test]
    fn recognizes_a_regular_pulse_and_rejects_silence_or_isolated_attacks() {
        let mut onsets = vec![0.; 1800];
        assert!(pulse(&onsets).is_none());
        for i in [3, 189, 531, 740, 1520] {
            onsets[i] = 0.5;
        }
        assert!(pulse(&onsets).is_none());
        for i in (7..1800).step_by(50) {
            onsets[i] = if i % 200 == 7 { 1. } else { 0.6 };
        }
        let Pulse { phase, period, .. } = pulse(&onsets).unwrap();
        assert!((period - 50.).abs() <= 0.1 && (phase - 7.).abs() <= 1.);
    }
}

#[cfg(test)]
mod bench {
    use crate::playback::clicks::wav;

    fn grid(rate: u32, bpm: u32, meter: u32, channels: [f32; 2], intro: bool) -> Vec<(u32, bool)> {
        let samples = (0..rate * 42).flat_map(|i| {
            let time = (i as f64 / rate as f64 - 0.073) * bpm as f64 / 60.;
            let hit = if time >= 0. && time.fract() < 0.008 * bpm as f64 / 60. {
                if time as u32 % meter == 0 {
                    0.93
                } else {
                    0.36
                }
            } else {
                0.
            };
            channels.map(|gain| gain * hit)
        });
        wav(rate, 2, samples)
            .edge_beats(42_000, intro)
            .unwrap_or_default()
    }

    #[test]
    fn stereo_and_meter() {
        for (rate, bpm, meter, channels) in [
            (44100, 120, 4, [1., 1.]),
            (44100, 60, 4, [1., 1.]),
            (48000, 200, 4, [1., 1.]),
            (48000, 120, 4, [0., 1.]),
            (44100, 97, 3, [1., -1.]),
            (48000, 153, 4, [1., 0.]),
        ] {
            let beats = grid(rate, bpm, meter, channels, true);
            assert!(beats.len() > 15, "{rate} {bpm} {channels:?}");
            let measured =
                60000. * (beats.len() - 1) as f64 / (beats.last().unwrap().0 - beats[0].0) as f64;
            assert!((measured - bpm as f64).abs() <= 0.5, "{bpm} vs {measured}");
            for (i, &(ms, down)) in beats.iter().enumerate() {
                let error = ms as f64 - 73. - i as f64 * 60000. / bpm as f64;
                assert!(error.abs() <= 15., "{bpm} beat {i}: {error} ms");
                assert_eq!(down, i % meter as usize == 0, "{bpm} beat {i}");
            }
        }
    }

    #[test]
    fn free_intro_stays_outside_the_detected_grid() {
        let rate = 44100;
        let mut audio = wav(
            rate,
            1,
            (0..rate * 18).map(|i| {
                let t = i as f32 / rate as f32;
                if t < 5. {
                    0.02 * (t * 1260.).sin()
                } else if (t - 5.07).rem_euclid(0.5) < 0.008 {
                    0.9
                } else {
                    0.
                }
            }),
        );
        let started = std::time::Instant::now();
        let (grid, levels) = audio.edge_rhythm(18000, true).unwrap();
        assert_eq!(levels.len(), 180);
        assert!(levels[50][0] > levels[45][0] && levels[45][1] > 0);
        eprintln!(
            "18 s mono cold analysis {:?}, first {} ms",
            started.elapsed(),
            grid[0].0
        );
        assert!(grid[0].0.abs_diff(5070) <= 15);
        assert!(grid.last().unwrap().0.abs_diff(17570) <= 15);
    }

    #[test]
    fn octave_confidence_depends_on_subdivision_strength() {
        for (offbeat, expected) in [(0.15, 80.), (0.95, 40.)] {
            let mut attacks = [0.; 1800];
            for i in (5..1800).step_by(40) {
                attacks[i] = if (i - 5) % 80 == 0 { 1. } else { offbeat };
            }
            let pulse = super::pulse(&attacks).unwrap();
            assert!((pulse.period - expected).abs() <= 0.1, "{}", pulse.period);
        }
    }
    #[test]
    fn limits_unobserved_beats() {
        for intro in [true, false] {
            let beats = grid(8000, 120, 4, [1., 1.], intro);
            assert!(beats.len() >= 32);
            assert!(if intro {
                beats.last().unwrap().0 <= 20_000
            } else {
                beats[0].0 >= 22_000
            });
        }
    }
}
