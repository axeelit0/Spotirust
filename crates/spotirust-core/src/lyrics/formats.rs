//! Timed lyric formats, normalized to absolute milliseconds and UTF-8 byte offsets.
use super::{parse_lrc_timestamp, LyricLine, Lyrics, Syllable};
use quick_xml::{events::Event, Reader};

fn clock(s: &str) -> Option<u64> {
    let ms = if let Some(t) = s.strip_suffix("ms") {
        t.parse::<f64>().ok()?
    } else {
        let mut parts = s.trim_end_matches('s').rsplit(':');
        let mut seconds = parts.next()?.parse::<f64>().ok()?;
        for factor in [60., 3600.] {
            if let Some(x) = parts.next() {
                seconds += x.parse::<u32>().ok()? as f64 * factor;
            }
        }
        if parts.next().is_some() {
            return None;
        }
        seconds * 1000.
    };
    (0.0..=86_400_000.).contains(&ms).then(|| ms.round() as u64)
}

fn finish(mut lines: Vec<LyricLine>) -> Option<Lyrics> {
    lines.retain(|l| !l.words.trim().is_empty());
    if lines.is_empty() || lines.len() > 2048 {
        return None;
    }
    lines.sort_by_key(|l| l.start_ms);
    Some(Lyrics {
        lines,
        sync_type: "LINE_SYNCED".into(),
        ..Default::default()
    })
}

pub(super) fn ttml(xml: &str) -> Option<Lyrics> {
    let mut reader = Reader::from_str(xml);
    let mut lines = Vec::new();
    let mut current: Option<LyricLine> = None;
    let mut skip = 0usize;
    let mut depth = 0usize;
    let mut pending = None;
    loop {
        match reader.read_event().ok()? {
            Event::Eof => break,
            Event::DocType(_) => return None,
            Event::Start(e) => {
                depth += 1;
                if depth > 64 {
                    return None;
                }
                if skip != 0 {
                    continue;
                }
                let name = e.local_name();
                if !matches!(name.as_ref(), b"p" | b"span") {
                    continue;
                }
                let (mut begin, mut end, mut duration) = (None, None, None);
                for a in e.attributes() {
                    let a = a.ok()?;
                    let val = std::str::from_utf8(&a.value).ok()?;
                    match a.key.local_name().as_ref() {
                        b"begin" => begin = clock(val),
                        b"end" => end = clock(val),
                        b"dur" => duration = clock(val),
                        b"role" if matches!(val, "x-bg" | "x-translation" | "x-roman") => {
                            skip = depth
                        }
                        _ => {}
                    }
                }
                if skip != 0 {
                    continue;
                }
                let end_ms = end.or_else(|| Some(begin? + duration?));
                if name.as_ref() == b"p" {
                    current = Some(LyricLine {
                        start_ms: begin.unwrap_or(u64::MAX),
                        end_ms,
                        ..Default::default()
                    });
                } else if let Some(start_ms) = begin {
                    pending = Some((start_ms, end_ms));
                }
            }
            Event::End(e) => {
                if skip == 0 && e.local_name().as_ref() == b"p" {
                    let mut line = current.take()?;
                    line.words.truncate(line.words.trim_end().len());
                    if line.start_ms != u64::MAX && !line.words.is_empty() {
                        lines.push(line);
                    }
                    if lines.len() > 2048 {
                        return None;
                    }
                    pending = None;
                }
                if depth == skip {
                    skip = 0;
                }
                depth = depth.checked_sub(1)?;
            }
            item if skip == 0 && current.is_some() => {
                let part = match item {
                    Event::Text(t) => t.decode().ok()?.into_owned(),
                    Event::CData(t) => t.decode().ok()?.into_owned(),
                    Event::GeneralRef(r) => {
                        let entity = format!("&{};", r.decode().ok()?);
                        quick_xml::escape::unescape(&entity).ok()?.into_owned()
                    }
                    Event::Empty(e) if e.local_name().as_ref() == b"br" => " ".into(),
                    _ => continue,
                };
                let l = current.as_mut()?;
                for c in part.chars() {
                    if c.is_whitespace() {
                        if !l.words.is_empty() && !l.words.ends_with(' ') {
                            l.words.push(' ');
                        }
                    } else {
                        if let Some((start_ms, end_ms)) = pending.take() {
                            l.start_ms = l.start_ms.min(start_ms);
                            l.syllables.push(Syllable {
                                start: l.words.len(),
                                start_ms,
                                end_ms,
                            });
                        }
                        l.words.push(c);
                    }
                    if l.words.len() > 4096 {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    finish(lines)
}

fn pair(s: &str) -> Option<(u64, u64)> {
    let (a, d) = s.split_once(',')?;
    let start = a.parse::<u64>().ok()?;
    let end = start.checked_add(d.parse().ok()?)?;
    (end <= 86_400_000 && end > start).then_some((start, end))
}

pub(super) fn qrc(xml: &str) -> Option<Lyrics> {
    let mut reader = Reader::from_str(xml);
    let mut content = None;
    if xml.trim_start().starts_with('<') {
        loop {
            match reader.read_event().ok()? {
                Event::Start(e) | Event::Empty(e) => {
                    if let Some(a) = e.try_get_attribute("LyricContent").ok()? {
                        content = Some(
                            a.decoded_and_normalized_value(
                                quick_xml::XmlVersion::Implicit1_0,
                                reader.decoder(),
                            )
                            .ok()?
                            .into_owned(),
                        );
                        break;
                    }
                }
                Event::DocType(_) => return None,
                Event::Eof => break,
                _ => {}
            }
        }
    }
    let mut lines = Vec::new();
    let text = content.as_deref().unwrap_or(xml);
    for raw in text.split('[').skip(1).take(2048) {
        let Some((stamp, rest)) = raw.split_once(']') else {
            continue;
        };
        let Some((start_ms, end)) = pair(stamp) else {
            continue;
        };
        let mut l = LyricLine {
            start_ms,
            end_ms: Some(end),
            ..Default::default()
        };
        let mut from = 0;
        for (i, _) in rest.match_indices('(') {
            // Avoid repeated scans of a malformed row full of opening brackets.
            let tail = &rest[i + 1..];
            let Some(pos) = tail.bytes().take(24).position(|c| c == b')') else {
                continue;
            };
            let times = &tail[..pos];
            let Some((t, until)) = pair(times) else {
                continue;
            };
            let part = rest.get(from..i)?;
            if !part.trim().is_empty() {
                l.syllables.push(Syllable {
                    start: l.words.len() + part.len() - part.trim_start().len(),
                    start_ms: t,
                    end_ms: Some(until),
                });
            }
            l.words.push_str(part);
            from = i + times.len() + 2;
            if l.words.len() > 4096 {
                return None;
            }
        }
        if from > 0 {
            lines.push(l);
        }
    }
    finish(lines)
}

/// Enhanced LRC uses <mm:ss.xx> immediately before a word, sometimes with a final end marker.
pub(super) fn enhanced(text: &str, stamp: u64) -> LyricLine {
    let mut line = LyricLine {
        start_ms: stamp,
        ..Default::default()
    };
    let mut rest = text;
    while let Some((a, after)) = rest.split_once('<') {
        line.words.push_str(a);
        let Some(pos) = after.bytes().take(16).position(|c| c == b'>') else {
            line.words.push('<');
            rest = after;
            continue;
        };
        let (time, tail) = (&after[..pos], &after[pos + 1..]);
        let Some(ms) = parse_lrc_timestamp(time) else {
            line.words.push('<');
            rest = after;
            continue;
        };
        if let Some(prev) = line.syllables.last_mut() {
            if ms > prev.start_ms {
                prev.end_ms = Some(ms);
            }
        }
        if tail.trim().is_empty() {
            line.end_ms = Some(ms);
        } else {
            line.syllables.push(Syllable {
                start: line.words.len(),
                start_ms: ms,
                end_ms: None,
            });
        }
        rest = tail;
    }
    line.words.push_str(rest);
    line.words.truncate(line.words.trim_end().len());
    if line
        .syllables
        .iter()
        .any(|c| c.start >= line.words.len() || c.start_ms < stamp)
        || line
            .syllables
            .windows(2)
            .any(|p| p[0].start_ms >= p[1].start_ms || p[0].start >= p[1].start)
    {
        line.syllables.clear();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ttml_preserves_spaces_entities_and_word_boundaries() {
        let xml = r#"<tt xmlns:ttm="urn:tt"><p begin="00:00:02.500" end="5s"><span begin="2.5s" end="3s">Ár</span><span begin="3s">bol</span> &amp; <span begin="4100ms">luz</span><span ttm:role="x-bg">extra</span></p></tt>"#;
        let l = ttml(xml).unwrap().lines.remove(0);
        assert_eq!(l.words, "Árbol & luz");
        assert_eq!(l.syllables[2].start, "Árbol & ".len());
        assert_eq!((l.start_ms, l.end_ms), (2500, Some(5000)));
        assert!(ttml("<!DOCTYPE tt><tt/>").is_none());
    }
    #[test]
    fn qrc_and_inline_lrc_use_absolute_time() {
        let l = qrc(
            r#"<QrcInfos><Lyric_1 LyricContent="[500,900]Sol (500,300)mar(800,600)"/></QrcInfos>"#,
        )
        .unwrap()
        .lines
        .remove(0);
        assert_eq!(l.words, "Sol mar");
        assert_eq!(l.syllables[1].start, 4);
        let l = enhanced("<00:00.500>Sol <00:00.80>mar<00:01.40>", 500);
        assert_eq!((l.syllables[1].start_ms, l.end_ms), (800, Some(1400)));
        assert_eq!(l.words, "Sol mar");
    }
}
