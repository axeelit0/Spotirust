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
        let mut n = 0u64;
        let (mut low, mut energy, mut previous) = (0f32, 0f32, 0f32);
        let alpha = 1. - (-std::f32::consts::TAU * 160. / rate as f32).exp();
        'read: loop {
            for frame in self.samples().chunks_exact(self.channels) {
                let x = frame[0];
                low += alpha * (x - low);
                energy += low.abs() + 0.18 * x.abs();
                n += 1;
                if n * 100 >= (envelope.len() as u64 + 1) * rate {
                    envelope.push((energy - previous).max(0.));
                    previous = energy;
                    energy = 0.;
                    if envelope.len() == 1800 {
                        break 'read;
                    }
                }
            }
            if !self.advance().ok()? {
                break;
            }
        }
        let (phase, period) = pulse(&envelope)?;
        let origin = start as f64 + phase * 10.;
        let beat_ms = period * 10.;
        // Extrapolate only over the transition window. No guesses for the rest of the track.
        let min = if intro {
            0
        } else {
            duration_ms.saturating_sub(40_000)
        };
        let max = if intro {
            duration_ms.min(40_000)
        } else {
            duration_ms
        };
        let first = ((min as f64 - origin) / beat_ms).ceil() as i32;
        let last = ((max as f64 - origin) / beat_ms).floor() as i32;
        Some(
            (first..=last)
                .map(|i| ((origin + i as f64 * beat_ms).round() as u32, i % 4 == 0))
                .collect(),
        )
    }
}

fn pulse(onsets: &[f32]) -> Option<(f64, f64)> {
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
    // Vote for periodic onsets in the 72–171 BPM range. Check phase coherence
    // across the entire sample rather than trusting one pair of adjacent attacks.
    let mut best = (0f32, 0., 0.);
    for step in 350..=833 {
        let period = step as f64 / 10.;
        let mut votes = [0f32; 84];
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
    let (_, phase, period) = best;
    let mut bars = [0f32; 4];
    let mut hits = 0;
    let mut last = i32::MIN;
    for (i, strength) in peaks {
        let beat = ((i - phase) / period).round() as i32;
        if (phase + beat as f64 * period - i).abs() <= 2. && beat != last {
            hits += 1;
            bars[beat.rem_euclid(4) as usize] += strength;
            last = beat;
        }
    }
    if hits < 8 || hits as f64 * period < onsets.len() as f64 * 0.58 {
        return None;
    }
    let down = (0..4).max_by(|&a, &b| bars[a].total_cmp(&bars[b]))?;
    Some((phase + down as f64 * period, period))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let (phase, period) = pulse(&onsets).unwrap();
        assert!((period - 50.).abs() <= 0.1 && (phase - 7.).abs() <= 1.);
    }
}
