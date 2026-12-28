//! Plan one automatic handover from the ending and opening beat grids.
//! The player already has the resampler, gain envelopes and bass crossover.
use super::{limit_ms, Blend, EqBlend, FilterBlend, Grid, Song};
use serde::{Deserialize, Serialize};

/// Read only already available files. The decoder and its buffers die with the job.
pub fn cached_beats(uri: &str, duration_ms: u64, intro: bool) -> Option<Grid> {
    use spotirust_audio::StreamDecoder;
    let mut audio = if crate::local_files::is_local_uri(uri) {
        StreamDecoder::file(&crate::local_files::path_for_uri(uri)?).ok()?
    } else {
        let (_, file) = crate::AudioCache::default_dir().open(uri)?;
        StreamDecoder::cached(file).ok()?
    };
    let (beats, wave) = audio.edge_rhythm(duration_ms, intro).unwrap_or_default();
    Some(Grid { beats, wave })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MixLength {
    Short,
    #[default]
    Balanced,
    Long,
}

impl MixLength {
    pub const ALL: [Self; 3] = [Self::Short, Self::Balanced, Self::Long];

    fn limits(self) -> (usize, u64, u64) {
        // Preferred bars, maximum synced overlap, unmetered fade.
        match self {
            Self::Short => (4, 12_000, 6_000),
            Self::Balanced => (8, 23_000, 10_000),
            Self::Long => (16, 35_000, 15_000),
        }
    }
}

/// Ignore only sustained near-silence at the edge. A missing or completely
/// silent waveform provides no evidence for trimming.
fn silence(song: &Song, intro: bool) -> u64 {
    let Some(wave) = song.grid.map(|grid| &grid.wave).filter(|w| !w.is_empty()) else {
        return 0;
    };
    let audible = |frame: &[u8; 3]| frame.iter().any(|&v| v > 9);
    let count = if intro {
        wave.iter().position(audible)
    } else {
        wave.iter().rev().position(audible)
    };
    let ms = song.duration_ms.saturating_mul(count.unwrap_or(0) as u64) / wave.len() as u64;
    if ms < 150 {
        0
    } else {
        ms.min(4_000).min(song.duration_ms / 20)
    }
}

#[derive(Clone, Copy)]
struct Phrase {
    at: u64,
    length: u64,
    meter: usize,
    jitter_ms: f64,
}

/// Require a steady pulse throughout the actual overlap. A whole-song BPM
/// alone can be misleading during a free-time intro or a slowing outro.
fn phrase(song: &Song, edge: u64, intro: bool, bars: usize) -> Option<Phrase> {
    let beats = song.beats();
    let (start, end) = if intro {
        let first = beats.partition_point(|b| (b.0 as u64) < edge.saturating_sub(100));
        let mut down = (first..beats.len()).filter(|&i| beats[i].1);
        (down.next()?, down.nth(bars - 1)?)
    } else {
        let last = beats.partition_point(|b| b.0 as u64 <= edge);
        let mut down = (0..last).rev().filter(|&i| beats[i].1);
        let end = down.next()?;
        (down.nth(bars - 1)?, end)
    };
    let mut at = beats[start].0 as u64;
    let until = beats[end].0 as u64;
    if until > song.duration_ms
        || (intro && at.abs_diff(edge) > 10_000)
        || (!intro && until.abs_diff(edge) > 4_000)
    {
        return None;
    }
    let length = until.checked_sub(at)?;
    let count = end - start;
    let meter = count / bars;
    let period = length as f64 / count as f64;
    if !(2..=8).contains(&meter) || count != meter * bars || !(200.0..=1_200.0).contains(&period) {
        return None;
    }
    let mut squared_error = 0.;
    for (i, &(time, downbeat)) in beats[start..=end].iter().enumerate() {
        let expected = at as f64 + i as f64 * period;
        squared_error += (time as f64 - expected).powi(2);
        if downbeat != (i % meter == 0) || (time as f64 - expected).abs() > 55. {
            return None;
        }
    }
    // A melodic pickup can precede the drums. Project the first measured
    // downbeat back by whole bars, retaining the opening of the recording.
    if intro && at.abs_diff(edge) > 2_500 {
        // Avoid committing to a long sixteen-bar overlay on an inferred pickup.
        if bars > 8 { return None; }
        let back = ((at - edge) * bars as u64 / length).min(4);
        at -= back * length / bars as u64;
        if at.abs_diff(edge) > 2_500 { return None; }
    }
    let jitter_ms = (squared_error / (count + 1) as f64).sqrt();
    Some(Phrase { at, length, meter, jitter_ms })
}

impl Grid {
    /// Count only complete, steady bars near the edge that will actually play.
    pub fn supports_mix_edge(&self, duration_ms: u64, intro: bool) -> bool {
        if self.beats.len() < 9 || duration_ms < 250 { return false; }
        let song = Song { duration_ms, grid: Some(self), bpm: 0. };
        let trim = silence(&song, intro);
        phrase(&song, if intro { trim } else { duration_ms - trim }, intro, 2).is_some()
    }
}
/// Average low-band level for one section of the overlap. Values are
/// normalized per track, so compare sections of the same track only.
fn bass(song: &Song, section: Phrase, quarter: u64) -> Option<f32> {
    let wave = &song.grid?.wave;
    let index = |q: u64| {
        let ms = section.at + section.length * q / 4;
        (ms.saturating_mul(wave.len() as u64) / song.duration_ms) as usize
    };
    let part = wave.get(index(quarter)..index(quarter + 1))?;
    (part.len() >= 4)
        .then(|| part.iter().map(|frame| frame[0] as f32).sum::<f32>() / part.len() as f32)
}

fn bass_swap(a: &Song, b: &Song, left: Phrase, right: Phrase) -> EqBlend {
    // Move the swap to a real bar line if the old kick dies early or the
    // new bassline arrives late. Leave ambiguous pairs at the midpoint.
    let drops = |loud: Option<f32>, quiet: Option<f32>| {
        loud.zip(quiet)
            .is_some_and(|(x, y)| x > 45. && y < x * 0.45)
    };
    if drops(bass(b, right, 3), bass(b, right, 2)) {
        EqBlend::BassSwapAtEnd
    } else if drops(bass(a, left, 0), bass(a, left, 1)) {
        EqBlend::BassSwapAtStart
    } else {
        EqBlend::BassSwap
    }
}

// Prefer the strongest entrance of the kick after a quiet pickup. Otherwise
// keep the two halves comparable in length and change rhythm on a bar line.
fn rhythm_entry(song: &Song, right: Phrase, bars: usize, intro: u64, tail: u64) -> u64 {
    let beats = bars * right.meter;
    let at = |i: usize| right.at + (i as u64 * right.length) / beats as u64;
    let wave = song.grid.map(|g| g.wave.as_slice()).unwrap_or_default();
    let level = |from: u64, to: u64| -> Option<f32> {
        let index = |ms| (ms * wave.len() as u64 / song.duration_ms) as usize;
        let span = wave.get(index(from)..index(to))?;
        (span.len() >= 4).then(|| span.iter().map(|x| x[0] as f32).sum::<f32>() / span.len() as f32)
    };
    let beat = right.length / beats as u64;
    let mut entry = None;
    let mut best = 0.;
    for i in right.meter..=beats {
        let t = at(i);
        let Some(before) = level(t.saturating_sub(2 * beat), t) else { continue };
        let Some(after) = level(t, t + 2 * beat) else { continue };
        let rise = after - before;
        if before < 35. && after > 60. && rise > best {
            entry = Some(t);
            best = rise;
        }
    }
    entry.unwrap_or_else(|| {
        let minimum = if bars >= 4 { 2 } else { 1 };
        (minimum..=bars).map(|i| at(i * right.meter))
            .min_by_key(|t| t.abs_diff(intro + tail + beat))
            .unwrap_or(right.at + right.length)
    })
}

/// Align the last strong beat of the old groove with the new rhythm.
fn echo_handoff(
    a: &Song,
    b: &Song,
    outro: u64,
    intro: u64,
    length: MixLength,
    limit: u64,
) -> Option<Blend> {
    let left = phrase(a, outro, false, 2)?;
    // Start the overlap earlier by whole bars. Keep the final downbeat
    // fixed and fall back to shorter spans when a track has little room.
    let (target, tail_bars) = match length {
        MixLength::Short => (2, 2),
        MixLength::Balanced => (3, 3),
        MixLength::Long => (4, 4),
    };
    let (right, bars, tail) = (1..=tail_bars).rev().find_map(|n| {
        let tail = left.length * n / 2;
        (1..=target).rev().find_map(|bars| {
            let right = phrase(b, intro, true, bars)?;
            (right.at + right.length + tail <= intro + limit
                && right.at + right.length + tail <= left.at + left.length + intro)
                .then_some((right, bars, tail))
        })
    })?;
    let beat = right.length / (bars * right.meter) as u64;
    if !(220..=1_000).contains(&beat) {
        return None;
    }
    let pivot = rhythm_entry(b, right, bars, intro, tail);
    let source_lead = pivot.checked_sub(intro)?;
    let end = left.at + left.length;
    if source_lead + tail > limit || source_lead < beat || tail < beat {
        return None;
    }
    // No safe common phrase, even at half or double time. Align one strong
    // beat and leave both recordings at their original tempo.
    Some(Blend {
        leave_ms: end.checked_sub(tail + source_lead)?,
        enter_ms: intro,
        length_ms: source_lead + tail,
        speed: 1.,
        eq: EqBlend::BassSwap,
        echo_ms: beat as u32,
        echo_handoff_ms: source_lead as u32,
        outgoing_beat_ms: (left.length as f64 / (2 * left.meter) as f64).round() as u32,
        echo_amount: 0.17,
        echo_feedback: 0.30,
        ..Blend::default()
    })
}

// Avoid centering a long overlay on a breakdown in both tracks. The bins
// are normalized per track, so only compare the middle with its own flanks.
fn breakdown(song: &Song, section: Phrase) -> bool {
    let Some(wave) = song.grid.map(|grid| &grid.wave).filter(|v| !v.is_empty()) else {
        return false;
    };
    let bin = |q| ((section.at + section.length * q / 4) * wave.len() as u64 / song.duration_ms) as usize;
    let energy = |a, b| {
        let part = wave.get(bin(a)..bin(b))?;
        (part.len() >= 4).then(|| part.iter().map(|v| *v.iter().max().unwrap() as f32).sum::<f32>() / part.len() as f32)
    };
    matches!((energy(0, 1), energy(1, 3), energy(3, 4)), (Some(x), Some(y), Some(z))
        if x.max(z) > 45. && y < x.max(z) * 0.3)
}
/// Align complete bars, including half/double time. The incoming deck starts
/// locked to the old beat, then both decks move towards the new tempo.
pub fn automix(a: &Song, b: &Song, length: MixLength) -> Option<Blend> {
    let limit = limit_ms(a, b);
    if limit < 250 {
        return None;
    }
    let outro = a.duration_ms - silence(a, false);
    let intro = silence(b, true);
    let (preferred, max_ms, fade_ms) = length.limits();
    let mut best = None;
    let mut best_cost = f64::INFINITY;
    for bars in [16, 8, 4, 2, 1].into_iter().filter(|&n| n <= preferred) {
        let Some(left) = phrase(a, outro, false, bars) else {
            continue;
        };
        if left.length > limit.min(max_ms) {
            continue;
        }
        for incoming in [bars, bars * 2, bars / 2] {
            if incoming == 0 { continue; }
            let Some(right) = phrase(b, intro, true, incoming) else {
                continue;
            };
            let speed = right.length as f32 / left.length as f32;
            if right.meter == left.meter && (0.8..=1.25).contains(&speed) {
                // A short, steady phrase can sync at the same rates previously
                // reserved for echo. Keep the full outgoing audio at native pitch.
                let wide = !(0.9..=1.1).contains(&speed);
                let direct = wide || bars == 1;
                if direct && (left.jitter_ms.max(right.jitter_ms) > 15.
                    || left.length > 10_000 || right.at.abs_diff(intro) > 2500) {
                    continue;
                }
                // Keep longer phrases unless halving the overlap saves about
                // 15 ms of timing error. Compare both grids on the output clock.
                let cost = left.jitter_ms.hypot(right.jitter_ms / speed as f64)
                    + 15. * (preferred / bars).ilog2() as f64
                    + 100. * (speed as f64 - 1.).abs()
                    + if breakdown(a, left) && breakdown(b, right) { 24. } else { 0. };
                if cost >= best_cost {
                    continue;
                }
                best_cost = cost;
                let eq = if bars % 4 == 0 && incoming % 4 == 0 {
                    bass_swap(a, b, left, right)
                } else {
                    EqBlend::BassSwap
                };
                best = Some(Blend {
                    leave_ms: left.at,
                    enter_ms: right.at,
                    length_ms: left.length,
                    bars: bars as u8,
                    speed: if (speed - 1.).abs() < 0.001 {
                        1.
                    } else {
                        speed
                    },
                    // With no loop, release the lock after the last shared beat.
                    loop_ms: if direct { 0 } else { (left.length / 2) as u32 },
                    glide_ms: if direct { left.length.clamp(2000, 5000) as u32 }
                        else { (left.length / 2) as u32 },
                    eq,
                    // Sweep the old deck out after the low end has changed hands.
                    filter: if eq == EqBlend::BassSwapAtEnd {
                        FilterBlend::None
                    } else {
                        FilterBlend::HighPassHalf
                    },
                    ..Blend::default()
                });
            }
        }
    }

    if best.is_some() {
        return best;
    }
    if let Some(blend) = echo_handoff(a, b, outro, intro, length, limit.min(max_ms)) {
        return Some(blend);
    }

    // Local files, missing analysis or live recordings with an unstable pulse.
    let length_ms = fade_ms.min(limit);
    Some(Blend {
        leave_ms: outro - length_ms,
        enter_ms: intro,
        length_ms,
        speed: 1.,
        ..Blend::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mix::Grid;

    fn grid(period: u32) -> Grid {
        Grid {
            beats: (0..=120_000 / period)
                .map(|i| (i * period, i % 4 == 0))
                .collect(),
            wave: Vec::new(),
        }
    }

    fn song(grid: Option<&Grid>) -> Song<'_> {
        Song {
            duration_ms: 120_000,
            bpm: 0.,
            grid,
        }
    }

    #[test]
    fn confidence_depends_on_actual_edge_and_phase() {
        let mut g = grid(500);
        assert!(g.supports_mix_edge(120000, true) && g.supports_mix_edge(120000, false));
        g.beats[2].0 += 120;
        assert!(!g.supports_mix_edge(120000, true));
        assert!(g.supports_mix_edge(120000, false));
        g.beats.truncate(100);
        assert!(!g.supports_mix_edge(120000, false));
    }
    #[test]
    fn avoids_overlapping_two_breakdowns() {
        let mut a = grid(500);
        let mut b = grid(500);
        a.wave = vec![[110; 3]; 1200];
        b.wave = a.wave.clone();
        let bars = |a: &Grid, b: &Grid| automix(&song(Some(a)), &song(Some(b)), MixLength::Balanced).unwrap().bars;
        a.wave[1080..1160].fill([12; 3]);
        assert_eq!(bars(&a, &b), 8);
        b.wave[40..120].fill([12; 3]);
        assert_eq!(bars(&a, &b), 4);
    }
    #[test]
    fn prefers_a_tighter_overlap_but_tolerates_small_jitter() {
        let a = grid(500);
        for (error, expected) in [(7, 8), (45, 4)] {
            let mut b = grid(500);
            for beat in &mut b.beats[20..28] {
                beat.0 += error;
            }
            let mix = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Balanced).unwrap();
            assert_eq!(mix.bars, expected);
            assert_eq!(mix.leave_ms + mix.length_ms, 120_000);
        }
    }
    #[test]
    fn aligns_downbeats_and_swaps_bass() {
        let a = grid(500);
        for period in [510, 255, 1020] {
            let b = grid(period);
            let mix = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Balanced).unwrap();
            assert_eq!(
                (mix.leave_ms, mix.enter_ms, mix.length_ms),
                (104_000, 0, 16_000)
            );
            assert_eq!(mix.bars, 8);
            assert_eq!((mix.loop_ms, mix.glide_ms), (8_000, 8_000));
            assert!((mix.incoming_ms() - 16_240.).abs() < 0.1);
            assert!((mix.speed - 1.02).abs() < 0.001);
            assert_eq!(mix.eq, EqBlend::BassSwap);
        }
    }

    #[test]
    fn avoids_forced_sync_and_trims_only_quiet_edges() {
        let mut a = grid(500);
        let mut b = Grid::default();
        a.wave = vec![[76; 3]; 1200];
        b.wave = a.wave.clone();
        a.wave[1180..].fill([0; 3]);
        b.wave[..10].fill([0; 3]);
        let mix = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Short).unwrap();
        assert_eq!(
            (mix.leave_ms, mix.enter_ms, mix.length_ms),
            (112_000, 1_000, 6_000)
        );
        assert_eq!((mix.speed, mix.bars, mix.eq), (1., 0, EqBlend::None));
        let mut drift = grid(500);
        drift.beats[2].0 += 120;
        let mix = automix(&song(Some(&a)), &song(Some(&drift)), MixLength::Balanced).unwrap();
        assert_eq!(mix.bars, 0);
    }

    #[test]
    fn keeps_the_melodic_pickup_when_the_drums_start_late() {
        let a = grid(500);
        let mut b = grid(480);
        b.beats.drain(..12);
        let mix = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Long).unwrap();
        assert_eq!((mix.bars, mix.enter_ms), (8, 0));
        assert!((mix.speed - 0.96).abs() < 0.001);
    }

    #[test]
    fn distant_tempos_follow_the_bass_entrance_after_a_quiet_pickup() {
        let a = grid(400);
        let mut b = grid(540);
        b.wave = vec![[0, 70, 30]; 1200];
        b.wave[86..].fill([120, 100, 30]);
        let mix = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Long).unwrap();
        assert_eq!(mix.echo_handoff_ms, 8640);
        assert_eq!(mix.intro_stem_ms(), 9180);
        assert_eq!((mix.leave_ms + u64::from(mix.echo_handoff_ms)) % 1600, 0);
        b.wave.fill([120, 100, 30]);
        let drums = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Long).unwrap();
        assert_eq!(drums.echo_handoff_ms, 6480);
        assert!(drums.length_ms < mix.length_ms);
    }

    #[test]
    fn stable_pairs_sync_before_echo_at_every_length() {
        for (old, new, speed) in [(500, 400, 0.8), (500, 625, 1.25),
            (500, 820, 0.82), (820, 500, 1.2195122)] {
            let (a, b) = (grid(old), grid(new));
            for length in MixLength::ALL {
                let plan = automix(&song(Some(&a)), &song(Some(&b)), length).unwrap();
                assert!(plan.bars > 0 && plan.glide_ms > 0);
                assert_eq!((plan.echo_handoff_ms, plan.echo_ms, plan.loop_ms), (0, 0, 0));
                assert!((plan.speed - speed).abs() < 0.001);
                assert!((plan.incoming_ms() / (new * 4) as f64).fract().min(
                    1. - (plan.incoming_ms() / (new * 4) as f64).fract()) < 0.0001);
            }
        }
    }

    #[test]
    fn one_clean_bar_is_better_than_echo() {
        let a = grid(500);
        let mut b = grid(600);
        b.beats.truncate(5);
        let plan = automix(&song(Some(&a)), &song(Some(&b)), MixLength::Balanced).unwrap();
        assert_eq!((plan.bars, plan.echo_handoff_ms, plan.length_ms), (1, 0, 2000));
    }

    #[test]
    fn echo_extends_both_sides_in_whole_bars_and_respects_the_limit() {
        let (a, b) = (grid(500), grid(660));
        let (a, b) = (song(Some(&a)), song(Some(&b)));
        for (length, bars) in MixLength::ALL.into_iter().zip([2, 3, 4]) {
            let mix = automix(&a, &b, length).unwrap();
            assert_eq!(mix.length_ms - u64::from(mix.echo_handoff_ms), bars * 2000);
            assert_eq!(mix.leave_ms + mix.length_ms, a.duration_ms);
            assert!(mix.echo_handoff_ms >= 5280);
        }
        let short = echo_handoff(&a, &b, a.duration_ms, 0, MixLength::Long, 4700).unwrap();
        assert_eq!(short.length_ms, 4640);
    }

    #[test]
    fn echo_only_for_tempos_that_cannot_lock() {
        let a = grid(500);
        for period in [375, 660, 700] {
            let b = grid(period);
            for length in MixLength::ALL {
                let mix = automix(&song(Some(&a)), &song(Some(&b)), length).unwrap();
                assert_eq!((mix.bars, mix.speed, mix.glide_ms), (0, 1., 0));
                assert!(mix.echo_handoff_ms > 0);
                assert_eq!(mix.outgoing_beat_ms, 500);
                assert_eq!(mix.echo_ms, period);
                assert_eq!((mix.leave_ms + u64::from(mix.echo_handoff_ms)) % 2000, 0);
                assert_eq!(mix.intro_pivot_ms() % (period * 4), 0);
            }
        }
    }

    #[test]
    fn bass_changes_hands_on_the_bar_with_the_new_kick() {
        let mut a = grid(500);
        let mut b = grid(500);
        a.wave = vec![[100; 3]; 1200];
        b.wave = a.wave.clone();
        a.wave[1080..].fill([5, 80, 90]);
        let plan = |a: &Grid, b: &Grid| {
            automix(&song(Some(a)), &song(Some(b)), MixLength::Balanced).unwrap()
        };
        let early = plan(&a, &b);
        assert_eq!(early.eq, EqBlend::BassSwapAtStart);
        assert_eq!(early.filter, FilterBlend::HighPassHalf);
        b.wave[..120].fill([5, 80, 90]);
        assert_eq!(plan(&a, &b).eq, EqBlend::BassSwapAtEnd);
    }

    #[test]
    fn safe_lengths_without_metadata() {
        let a = song(None);
        let b = Song {
            duration_ms: 12_000,
            ..a
        };
        assert_eq!(automix(&a, &b, MixLength::Long).unwrap().length_ms, 2_400);
        let tiny = Song {
            duration_ms: 900,
            ..a
        };
        assert!(automix(&tiny, &b, MixLength::Short).is_none());
        for (len, ms) in MixLength::ALL.into_iter().zip([6000, 10000, 15000]) {
            let mix = automix(&a, &a, len).unwrap();
            assert_eq!(mix.leave_ms + ms, a.duration_ms);
            assert_eq!(mix.speed, 1.);
        }
    }
}
