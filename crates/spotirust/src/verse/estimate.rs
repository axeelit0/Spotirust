//! Fallback for line-only providers. Runs once on entry to a line, never per frame.
use super::{interval, lyrics, Timing};
use lyrics::{LyricLine, Lyrics, Syllable};

fn english(line: &str, language: Option<&str>) -> bool {
    if let Some(tag) = language.filter(|s| !s.is_empty() && *s != "und") {
        return tag.starts_with("en");
    }
    line.split_whitespace().any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "the"
                | "and"
                | "i"
                | "i'm"
                | "you"
                | "in"
                | "that"
                | "it's"
                | "this"
                | "my"
                | "your"
                | "with"
        )
    })
}

/// Count vowel groups rather than spelling length. Accented weak vowels
/// and adjacent strong vowels are separate nuclei in Spanish.
fn weight(raw: &str, en: bool) -> f32 {
    let token = raw
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let w = token.as_str();
    if w.is_empty() {
        return 0.1;
    }
    let mut groups = 0usize;
    let mut stretch = 0;
    let mut previous = ' ';
    let strong = |c| "aeoáéó".contains(c);
    let vowel = |c| "aeiouáéíóúüàèìòùâêîôûäëïöãõąęыаеёиоуэюя".contains(c);
    let mut count = 0;
    for c in w.chars().filter(|c| c.is_alphabetic()) {
        count += 1;
        if vowel(c) {
            if !vowel(previous)
                || (!en
                    && previous != c
                    && ((strong(c) && strong(previous))
                        || "íú".contains(c)
                        || "íú".contains(previous)))
            {
                groups += 1;
            } else if c == previous {
                stretch += 1;
            }
        }
        previous = c;
    }
    if en && groups > 1 && w.ends_with('e') && !w.ends_with("le") {
        groups -= 1;
    }
    if en
        && matches!(
            w,
            "through" | "though" | "thought" | "one" | "don't" | "you're" | "i'm"
        )
    {
        groups = 1;
    }
    if groups == 0 {
        return (count as f32 * 0.75).max(0.75);
    }
    let short = matches!(
        w,
        "a" | "an"
            | "the"
            | "to"
            | "of"
            | "and"
            | "in"
            | "el"
            | "la"
            | "de"
            | "en"
            | "un"
            | "y"
            | "al"
    );
    let stress = if short { 0.68 } else { 1. };
    stress
        * (0.32 + groups as f32 * 0.72 + count.min(10) as f32 * 0.042 + stretch.min(4) as f32 * 0.2)
}

fn pause(word: &str) -> f32 {
    match word.chars().next_back() {
        Some(',' | ';' | ':' | '—' | '，') => 0.36,
        Some('.' | '?' | '!' | '…' | '。') => 0.58,
        _ => 0.,
    }
}

fn repeated(l: &Lyrics, index: usize, duration: u64, length: u64) -> Option<Vec<Syllable>> {
    let line = &l.lines[index];
    let (i, sample) = l
        .lines
        .iter()
        .enumerate()
        .filter(|(_, s)| s.syllables.len() > 1 && s.words == line.words)
        .min_by_key(|(i, _)| interval(l, *i, duration).abs_diff(length))?;
    let prior = interval(l, i, duration);
    if prior.abs_diff(length) > length / 5 {
        return None;
    }
    let map = |t: u64| {
        line.start_ms.saturating_add(
            ((t.saturating_sub(sample.start_ms).min(prior) as u128 * length as u128)
                / prior as u128) as u64,
        )
    };
    Some(
        sample
            .syllables
            .iter()
            .map(|s| Syllable {
                start: s.start,
                start_ms: map(s.start_ms),
                end_ms: s.end_ms.map(map),
            })
            .collect(),
    )
}

pub(super) fn for_line(l: &Lyrics, index: usize, duration: u64) -> Timing {
    let line = &l.lines[index];
    let length = interval(l, index, duration);
    if !line.syllables.is_empty() || line.words.trim().is_empty() {
        return Timing::new(line, length);
    }
    let mut estimated = line.clone();
    if let Some(marks) = repeated(l, index, duration, length) {
        estimated.syllables = marks;
        return Timing::new(&estimated, length);
    }
    let en = english(&line.words, l.language.as_deref());
    let mut beats = Vec::new();
    let mut offset = 0;
    for word in line.words.split_whitespace() {
        let start = offset + line.words[offset..].find(word).unwrap_or_default();
        offset = start + word.len();
        beats.push((start, weight(word, en), pause(word)));
    }
    if beats.len() < 2 {
        return Timing::new(line, length);
    }
    if let Some(last) = beats.last_mut() {
        last.2 = 0.;
        last.1 *= 1.10;
    }
    let total: f32 = beats.iter().map(|&(_, w, gap)| w + gap).sum();
    let mut span = length as f32;
    if line.end_ms.is_none() {
        // Nearby lines indicate the local tempo. Cap only unusually long
        // gaps, never stretch a short line or override explicit end times.
        let mut rates = [0.; 6];
        let mut n = 0;
        for i in index.saturating_sub(3)..(index + 4).min(l.lines.len()) {
            if i == index {
                continue;
            }
            let other = &l.lines[i];
            let work: f32 = other
                .words
                .split_whitespace()
                .map(|s| weight(s, en) + pause(s))
                .sum();
            let d = interval(l, i, duration);
            if work > 0. && (300..=10000).contains(&d) {
                rates[n] = d as f32 / work;
                n += 1;
            }
        }
        rates[..n].sort_by(f32::total_cmp);
        let typical = if n > 0 {
            rates[n / 2].clamp(75., 850.)
        } else {
            450.
        };
        span = (span * 0.96).min((typical * total * 1.55).max(1100.));
    }
    if span < beats.len() as f32 * 25. {
        return Timing::new(line, length);
    }
    let unit = span / total;
    let mut cursor = 0.;
    let ms = |beat: f32| line.start_ms.saturating_add((beat * unit).round() as u64);
    for (start, width, gap) in beats {
        let start_ms = ms(cursor);
        cursor += width;
        estimated.syllables.push(Syllable {
            start,
            start_ms,
            end_ms: Some(ms(cursor)),
        });
        cursor += gap;
    }
    Timing::new(&estimated, length)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(start: u64, text: &str) -> LyricLine {
        LyricLine {
            start_ms: start,
            words: text.into(),
            ..Default::default()
        }
    }
    #[test]
    fn phonetics_pauses_and_tempo() {
        assert!(weight("through", true) < weight("away", true));
        assert!(weight("día", false) > weight("de", false));
        let l = Lyrics {
            lines: vec![
                row(0, "una palabra"),
                row(1500, "una, palabra"),
                row(18000, "una palabra"),
            ],
            ..Default::default()
        };
        let t = for_line(&l, 1, 19500);
        assert!(t.letters[3].end < t.letters[4].start);
        assert!(t.letters.last().unwrap().end < 4000.);
    }
    #[test]
    fn chorus_transfers_only_to_an_exact_repeat_and_preserves_original_marks() {
        let mut first = row(0, "una vez");
        first.syllables = vec![
            Syllable {
                start: 0,
                start_ms: 100,
                end_ms: Some(850),
            },
            Syllable {
                start: 4,
                start_ms: 1100,
                end_ms: None,
            },
        ];
        let l = Lyrics {
            lines: vec![first, row(2000, "una vez"), row(4200, "otra vez")],
            ..Default::default()
        };
        assert_eq!(for_line(&l, 0, 6200).letters[3].start, 1100.);
        assert_eq!(for_line(&l, 1, 6200).letters[3].start, 1210.);
        assert!(repeated(&l, 2, 6200, 2000).is_none());
    }
}
