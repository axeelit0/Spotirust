//! Conservative comparison of unique matching lines across a recording.
use super::Lyrics;
use std::collections::HashMap;

fn anchors(l: &Lyrics) -> HashMap<String, Option<i64>> {
    let mut out = HashMap::new();
    if l.sync_type == "UNSYNCED" {
        return out;
    }
    for row in &l.lines {
        let key: String = row
            .words
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if key.chars().count() < 8 {
            continue;
        }
        // Exclude repeated hooks rather than matching the wrong occurrence.
        out.entry(key)
            .and_modify(|v| *v = None)
            .or_insert(Some(row.start_ms as i64));
    }
    out
}

fn delta(pairs: &[(i64, i64)]) -> Option<i64> {
    if pairs.len() < 6 {
        return None;
    }
    let first = pairs[0].0;
    let span = pairs.last()?.0 - first;
    if span < 20_000 {
        return None;
    }
    let mut offsets: Vec<_> = pairs.iter().map(|p| p.1).collect();
    offsets.sort_unstable();
    let median = offsets[offsets.len() / 2];
    let mut thirds = [0; 3];
    for (at, diff) in pairs {
        if (diff - median).abs() <= 110 {
            thirds[(((at - first) * 3 / span) as usize).min(2)] += 1;
        }
    }
    if thirds.contains(&0) || thirds.iter().sum::<usize>() * 5 < pairs.len() * 4 {
        return None;
    }
    Some(median)
}

// Ask for a tie-break only if enough shared lines disagree. A single intro,
// repeated hook or punctuation change should not trigger another lookup.
pub(super) fn needs_tiebreak(candidates: &[(u8, Lyrics)]) -> bool {
    let mut timed = candidates.iter().filter(|(_, l)| l.sync_type != "UNSYNCED");
    let (Some((_, a)), Some((_, b)), None) = (timed.next(), timed.next(), timed.next()) else {
        return false;
    };
    let right = anchors(b);
    let mut shared = 0;
    let mut off = 0;
    for (key, start) in anchors(a) {
        if let (Some(t), Some(Some(other))) = (start, right.get(&key)) {
            shared += 1;
            if t.abs_diff(*other) >= 180 {
                off += 1;
            }
        }
    }
    shared >= 6 && off * 2 >= shared
}

// Rank the actual recording before falling back to the density of word marks.
// One detailed but shifted transcript must not beat two independent clocks.
pub(super) fn preferred(candidates: &[(u8, Lyrics)]) -> Option<usize> {
    if candidates.len() < 2 {
        return (!candidates.is_empty()).then_some(0);
    }
    let maps: Vec<_> = candidates.iter().map(|(_, l)| anchors(l)).collect();
    let mut support = vec![0u8; candidates.len()];
    let mut short = vec![false; candidates.len()];
    for (i, left) in maps.iter().enumerate() {
        for (j, right) in maps.iter().enumerate().skip(i + 1) {
            let mut pairs: Vec<_> = left
                .iter()
                .filter_map(|(key, start)| {
                    let at = (*start)?;
                    Some((at, at - (*right.get(key)?)?))
                })
                .collect();
            if pairs.len() < 6 {
                continue;
            }
            // Compare completeness only on matching texts. An instrumental
            // intro or a sparse vocal arrangement isn't a missing passage.
            if pairs.len() * 4 >= left.len().min(right.len()) * 3 {
                short[i] |= left.len() * 2 < right.len();
                short[j] |= right.len() * 2 < left.len();
            }
            pairs.sort_unstable();
            let Some(diff) = delta(&pairs) else { continue };
            let identical = pairs.iter().filter(|p| p.1.abs() <= 10).count();
            if diff.abs() <= 140 && identical * 5 < pairs.len() * 4 {
                support[i] += 1;
                support[j] += 1;
            }
        }
    }
    let mut best = 0;
    let score = |i: usize| {
        let (quality, _) = &candidates[i];
        let trusted = candidates.len() >= 3 && support[i] > 0;
        i32::from(*quality) + if trusted { 48 } else { 0 } - if short[i] { 56 } else { 0 }
    };
    for i in 1..candidates.len() {
        if score(i) > score(best) {
            best = i;
        }
    }
    Some(best)
}

pub(super) fn estimate(target: &Lyrics, others: &[Lyrics]) -> i64 {
    if others.len() < 2 {
        return 0;
    }
    let base = anchors(target);
    let mut votes = Vec::new();
    for other in others {
        let map = anchors(other);
        let mut pairs: Vec<_> = base
            .iter()
            .filter_map(|(key, start)| {
                let at = (*start)?;
                Some((at, at - (*map.get(key)?)?))
            })
            .collect();
        pairs.sort_unstable();
        // Mirrors may omit some lines or round stamps to centiseconds. Count
        // those only once, even when their provider labels differ.
        if votes.iter().any(|(_, prev): &(i64, Vec<(i64, i64)>)| {
            let common = pairs
                .iter()
                .filter(|(at, offset)| {
                    prev.binary_search_by_key(at, |p| p.0)
                        .is_ok_and(|idx| (prev[idx].1 - offset).abs() <= 10)
                })
                .count();
            common * 5 >= 4 * pairs.len().min(prev.len())
        }) {
            continue;
        }
        if let Some(shift) = delta(&pairs) {
            votes.push((shift, pairs));
        }
    }
    if votes.len() < 2 {
        return 0;
    }
    let min = votes.iter().map(|v| v.0).min().unwrap();
    let max = votes.iter().map(|v| v.0).max().unwrap();
    let shift = (min + max) / 2;
    if max - min > 100 || !(160..=2500).contains(&shift.abs()) {
        return 0;
    }
    shift
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::LyricLine;
    fn lines(offset: i64, drift: i64) -> Lyrics {
        let lines = (0..15)
            .map(|i| LyricLine {
                words: format!("Prueba número {i}"),
                start_ms: (5000 + i * 3100 + offset + i * drift) as u64,
                ..Default::default()
            })
            .collect();
        Lyrics {
            lines,
            sync_type: "LINE_SYNCED".into(),
            ..Default::default()
        }
    }
    #[test]
    fn only_a_real_timing_disagreement_needs_a_third_clock() {
        assert!(needs_tiebreak(&[(100, lines(0, 0)), (91, lines(-1000, 0))]));
        assert!(!needs_tiebreak(&[(100, lines(0, 0)), (60, lines(80, 0))]));
        assert!(!needs_tiebreak(&[
            (100, lines(0, 0)),
            (60, lines(950, 0)),
            (60, lines(990, 0))
        ]));
    }

    #[test]
    fn consensus_rejects_shift_drift_and_previews_but_keeps_good_word_marks() {
        for outlier in [lines(-2000, 0), lines(-250, 0), lines(0, 90)] {
            assert_eq!(
                preferred(&[(100, outlier), (56, lines(20, 0)), (60, lines(-20, 0))]),
                Some(2)
            );
        }
        let mut partial = lines(0, 0);
        partial.lines.truncate(6);
        assert_eq!(preferred(&[(100, partial), (60, lines(0, 0))]), Some(1));
        assert_eq!(
            preferred(&[(100, lines(0, 0)), (56, lines(20, 0)), (60, lines(-20, 0))]),
            Some(0)
        );
        assert_eq!(
            preferred(&[(100, lines(0, 0)), (56, lines(900, 0)), (60, lines(900, 0))]),
            Some(0)
        );
    }

    #[test]
    fn corrects_both_directions_but_not_drift_or_disagreement() {
        let base = lines(0, 0);
        for offset in [200, 2000, -1800] {
            assert_eq!(
                estimate(&base, &[lines(offset - 20, 0), lines(offset + 20, 0)]),
                -offset
            );
        }
        for (a, b) in [(-40, 30), (0, 1900), (900, 900), (2600, 2640)] {
            assert_eq!(estimate(&base, &[lines(a, 0), lines(b, 0)]), 0);
        }
        assert_eq!(estimate(&base, &[lines(1900, 0)]), 0);
        let mut mirror = lines(1904, 0);
        mirror.lines.remove(4);
        assert_eq!(estimate(&base, &[lines(1900, 0), mirror]), 0);
        assert_eq!(
            estimate(&lines(0, 80), &[lines(1950, 0), lines(2000, 0)]),
            0
        );
    }
    #[test]
    fn repeated_lines_and_outliers_do_not_drive_the_estimate() {
        let mut track = lines(0, 0);
        let refs = [lines(1950, 0), lines(2050, 0)];
        track.lines[4].start_ms += 700;
        assert_eq!(estimate(&track, &refs), -2000);
        for row in &mut track.lines {
            row.words = "Prueba número 1".into();
        }
        assert_eq!(estimate(&track, &refs), 0);
    }
}
