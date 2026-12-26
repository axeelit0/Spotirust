//! The drawer and the stage share the playback timeline and highlight settings.
use super::*;
use playback::active_line;
use rust_glass::widgets::scroll::{scroll_to, set_scroll_offset};
use std::rc::Rc;
mod estimate;

fn interval(l: &lyrics::Lyrics, n: usize, duration: u64) -> u64 {
    let x = &l.lines[n];
    let next = l.lines.get(n + 1).map(|p| p.start_ms).unwrap_or(duration);
    x.end_ms
        .filter(|ms| *ms > x.start_ms)
        .unwrap_or(next)
        .min(next)
        .saturating_sub(x.start_ms)
        .max(1)
}
/// Interpolate the player's periodic position samples between display frames.
/// The prediction is bounded to one short audio update, and never survives a seek.
#[derive(Clone, Copy)]
struct LyricClock {
    sample: u64,
    shown: f64,
    frame: f64,
}

impl LyricClock {
    fn update(previous: Option<Self>, sample: u64, frame: f64, playing: bool) -> Self {
        let mut shown = sample as f64;
        if playing {
            if let Some(prev) = previous {
                let elapsed = (frame - prev.frame) * 1000.;
                let predicted = prev.shown + elapsed;
                let drift = shown - predicted;
                if (0.0..80.).contains(&elapsed) && sample >= prev.sample && drift.abs() < 65. {
                    let correction = if sample == prev.sample { 0. } else { drift * 0.22 };
                    shown = (predicted + correction).max(prev.shown).min(shown + 35.);
                }
            }
        }
        Self { sample, shown, frame }
    }
}

/// Times relative to the line start. Keep one entry per visible grapheme, so a
/// space never costs a beat and combining marks stay with their base letter.
#[derive(Default)]
struct Letter {
    byte: usize,
    start: f32,
    end: f32,
    word_start: f32,
    word_end: f32,
    phrase_start: f32,
    phrase_end: f32,
}

struct Timing {
    start_ms: u64,
    letters: Vec<Letter>,
}

impl Timing {
    fn new(line: &lyrics::LyricLine, length: u64) -> Self {
        use unicode_segmentation::UnicodeSegmentation;
        let mut letters: Vec<_> = line.words.grapheme_indices(true)
            .filter(|(_, s)| !s.trim().is_empty())
            .map(|(byte, _)| Letter { byte, ..Default::default() })
            .collect();
        let start_ms = line.start_ms;
        let end = start_ms.saturating_add(length);
        let cues = &line.syllables;
        let timed = cues.last().is_some_and(|c| c.start_ms < end);
        let mut groups = Vec::new();
        if timed {
            for (i, cue) in cues.iter().enumerate() {
                let next = cues.get(i + 1);
                let limit = next.map_or(end, |s| s.start_ms);
                let first = letters.partition_point(|g| g.byte < cue.start);
                let last = next.map_or(letters.len(), |c| letters.partition_point(|g| g.byte < c.start));
                if last > first {
                    groups.push((first, last, cue.start_ms, cue.end_ms.unwrap_or(limit).min(limit)));
                }
            }
        } else if !letters.is_empty() {
            let sung = if line.end_ms.is_some() { length } else { (length.min(8000) * 95 / 100).max(1) };
            groups.push((0, letters.len(), start_ms, start_ms.saturating_add(sung)));
        }
        // Give adjoining cues one continuous wave. Across a real pause, let
        // the light settle completely before the next syllable starts.
        let mut first_group = 0;
        for (i, &(first, last, from, until)) in groups.iter().enumerate() {
            let span = until.saturating_sub(from) as f32 / (last - first) as f32;
            for (j, g) in letters[first..last].iter_mut().enumerate() {
                g.start = from.saturating_sub(start_ms) as f32 + j as f32 * span;
                g.end = g.start + span;
            }
            if groups.get(i + 1).is_none_or(|next| next.2 > until) {
                let (begin, _, onset, _) = groups[first_group];
                for g in &mut letters[begin..last] {
                    g.phrase_start = onset.saturating_sub(start_ms) as f32;
                    g.phrase_end = until.saturating_sub(start_ms) as f32;
                }
                first_group = i + 1;
            }
        }

        let spaced = line.words.contains(char::is_whitespace);
        let mut first = 0;
        for i in 1..=letters.len() {
            let boundary = i == letters.len() || if timed && !spaced {
                cues.binary_search_by_key(&letters[i].byte, |c| c.start).is_ok()
            } else {
                line.words[letters[i - 1].byte..letters[i].byte].contains(char::is_whitespace)
            };
            if boundary {
                let (a, b) = (letters[first].start, letters[i - 1].end);
                for g in &mut letters[first..i] {
                    g.word_start = a;
                    g.word_end = b;
                }
                first = i;
            }
        }
        Self { start_ms, letters }
    }

    fn at(&self, now: u64, mode: LyricMode) -> Sweep<'_> {
        let elapsed = now.saturating_sub(self.start_ms) as f32;
        let pending = self.letters.partition_point(|g| g.phrase_end <= elapsed);
        let repaint_ms = self.letters.get(pending).map(|g| (g.phrase_start - elapsed).max(0.) as u64);
        Sweep { letters: &self.letters, elapsed, mode, repaint_ms }
    }
}

struct Sweep<'a> {
    letters: &'a [Letter],
    elapsed: f32,
    mode: LyricMode,
    repaint_ms: Option<u64>,
}

#[derive(Default)]
struct Light {
    fill: f32,
    lift: f32,
    glow: f32,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

impl Sweep<'_> {
    fn light(&self, byte: usize) -> Light {
        let n = self.letters.partition_point(|g| g.byte <= byte);
        if n == 0 {
            return Light::default();
        }
        let g = &self.letters[n - 1];
        let now = self.elapsed;
        if now < g.phrase_start {
            return Light::default();
        }
        if now >= g.phrase_end {
            return Light { fill: 1., ..Default::default() };
        }
        let span = (g.end - g.start).max(1.);
        let word = (g.word_end - g.word_start).max(1.);
        let fill = if self.mode == LyricMode::Word {
            // Short words must finish before the next one. Sustained notes
            // can keep the slower whole-word fade.
            smooth((now - g.word_start) / (word * 0.6).min(320.))
        } else {
            ((now - g.start) / span).clamp(0., 1.)
        };
        let peak = g.start + span * 0.58;
        let cadence = (span * 0.65 + word * 0.09).clamp(32., 165.);
        let rise = span * 0.58 + cadence * 0.85;
        let fall = span * 0.42 + cadence * 1.65 + 85.;
        let wave = if now < peak {
            smooth(1. - (peak - now) / rise)
        } else {
            smooth(1. - (now - peak) / fall)
        };
        let envelope = smooth((now - g.phrase_start) / rise.min(90.))
            * smooth((g.phrase_end - now) / fall.min(130.));
        let pulse = wave * envelope;
        let lift = pulse * (0.085 + cadence * 0.00049);
        let glow = pulse * smooth(fill * 1.9);
        Light { fill, lift, glow }
    }

    fn glyph(&self, byte: usize) -> (f32, f32) {
        let light = self.light(byte);
        (light.fill, light.lift)
    }
}

fn paint_sweep(
    ui: &mut Ui, layout: &Rc<rust_glass::text::TextLayout>, at: Vec2, origin: Vec2,
    scale: f32, colors: [Color; 2], rtl: bool, sweep: &Sweep<'_>, glow: bool,
) {
    if glow && sweep.repaint_ms == Some(0) && ui.ctx.quality != Quality::Low {
        ui.painter().text_glow(at, layout, Color::hex(0xf1f6ff), scale, origin, |byte| {
            let light = sweep.light(byte);
            (light.glow, light.lift)
        });
    }
    if sweep.mode == LyricMode::Word {
        ui.painter().text_scaled_fill(at, layout, colors, scale, origin, |byte| sweep.glyph(byte));
    } else {
        ui.painter().text_sweep(at, layout, colors, scale, origin, rtl, |byte| sweep.glyph(byte));
    }
}

pub(super) fn provider_line(ui: &mut Ui, a: Rect, lyrics: &lyrics::Lyrics, source: &str, size: f32) {
    if lyrics.credits.is_empty() {
        center(ui, a, source, size, Weight::Medium, MUTED);
        return;
    }
    let name = (ui.ctx.measure(source, size, Weight::Medium).x + 10.).min(a.width() * 0.45);
    text(ui, sub(a, 0., 0., name, a.height()), source, size, Weight::Medium, MUTED);
    let w = (a.width() - name).max(0.) / lyrics.credits.len() as f32;
    for (i, (user, url)) in lyrics.credits.iter().enumerate() {
        let area = sub(a, name + i as f32 * w, 0., (w - 4.).max(0.), a.height());
        if link_text_ex(ui, ("lyric-credit", i), area, user, size, Weight::Semibold, accent_color()).0 {
            ui.ctx.host_commands.push(HostCommand::OpenUrl(url.clone()));
        }
    }
}

impl Desk {
    pub fn verse(&mut self, ui: &mut Ui, a: Rect, song: &Track, pos: u64, big: bool, old: bool) {
        let key = Route::Lyrics(song.uri.clone());
        if !old && song.uri.starts_with("spotify:track:") {
            self.ensure(&key)
        }
        let page = self.pages.get(&key).cloned();
        let Some(Page::Lyrics(l)) = page.as_deref() else {
            if old {
                return;
            }
            if self.loading.contains_key(&key) {
                spinner(ui, a.center(), 1.);
                return;
            }
            let reason = self.errors.get(&key).copied().unwrap_or("");
            let label = ui.layout_text(reason, &TextStyle::new(14.)
                .wrap((a.width() - 24.).clamp(60., 390.)).align(TextAlign::Center));
            let mid = a.center();
            let gap = if reason.is_empty() { 0. } else { label.size.y * 0.5 + 6. };
            center(ui, a.translate(vec2(0., -26. - gap)), tr("Lyrics unavailable"), 21., Weight::Bold, WHITE);
            if !reason.is_empty() {
                ui.painter().text(mid - label.size * 0.5, &label, MUTED);
            }
            if song.uri.starts_with("spotify:track:")
                && pill(
                    ui,
                    "retry",
                    Rect::from_center_size(mid + vec2(0., 30. + gap), vec2(112., 36.)),
                    tr("Retry"),
                    Some(Icon::Repeat),
                    false,
                )
            {
                self.reload(key)
            }
            return;
        };
        if l.lines.is_empty() {
            center(ui, a, tr("Instrumental"), 22., Weight::Bold, MUTED);
            return;
        }
        let clock_id = ui.make_id(("verse-clock", &song.uri, big));
        let running = !old && self.audio.is_playing() && !self.extra.reduce;
        let clock = LyricClock::update(ui.ctx.try_get(clock_id), pos, ui.ctx.time, running);
        ui.ctx.set(clock_id, clock);
        let delay = if self.remote_target().is_none() { self.audio.output_delay_ms } else { 0 };
        let (offset, delay) = self.extra.lyric_timing(&song.uri, l.correction_ms, delay);
        let now = (clock.shown.round() as u64).saturating_sub(delay).saturating_add_signed(offset);
        let active = active_line(l, now);
        let width = a.width().min(1380.);
        let synced = l.sync_type != "UNSYNCED";
        let flat = big && css::spotify();
        // Black text needs a cover that is bright enough, and the big player is dark at the bottom.
        let dark = self.v.expanded || self.cover_color(Some((&song.art, song.color))).luma() < 0.36;
        let size = if flat {
            (width * 0.034).clamp(24., 48.)
        } else if big {
            (width * 0.045).clamp(29., 64.)
        } else {
            if synced { (width * 0.081).clamp(21., 26.) } else { 21. }
        } * [0.85, 1., 1.16][self.extra.lyric_size.min(2)];
        let wrap = width * if big { 0.86 } else { 0.90 };
        let align = if synced || l.is_rtl {
            TextAlign::Right
        } else if big && !flat {
            TextAlign::Center
        } else {
            TextAlign::Left
        };
        let style = TextStyle::new(size)
            .weight(if synced { Weight::Black } else { Weight::Bold })
            .wrap(wrap)
            .align(align);
        let b = rect(a.center().x - width * 0.5, a.top(), width, a.height() - 30.);
        let provider = l
            .provider_display_name
            .as_deref()
            .or(l.provider.as_deref())
            .unwrap_or(tr("Lyrics"));
        let source = rect(b.left(), b.bottom() + 4., width, 24.);
        if flat && l.credits.is_empty() {
            text(ui, source.translate(vec2(6., 0.)), provider, 13., Weight::Medium, Color::white(0.7))
        } else {
            provider_line(ui, source, l, provider, 12.);
        }
        ui.in_rect(("verse", &song.uri, big), b, |ui| {
            let id = ui.make_id(("metric", wrap.to_bits(), size.to_bits(), l.lines.len(), synced, align));
            let pad = size * if synced { 1.18 } else { 0.78 };
            let heights: Rc<Vec<f32>> = ui.ctx.try_get(id).unwrap_or_else(|| {
                let v = Rc::new(
                    l.lines
                        .iter()
                        .map(|line| ui.layout_text(&line.words, &style).size.y.max(size) + pad)
                        .collect::<Vec<_>>(),
                );
                ui.ctx.set(id, v.clone());
                v
            });
            let lead = if l.sync_type == "UNSYNCED" {
                0.
            } else {
                (b.height() - heights[0]).max(0.) * 0.5
            };
            let tail = if l.sync_type == "UNSYNCED" {
                0.
            } else {
                (b.height() - heights.last().unwrap()).max(0.) * 0.5
            };
            let manual = ui.make_id("manual");
            if ui.ctx.input.scroll.y != 0. && ui.ctx.input.pointer.is_some_and(|p| b.contains(p)) {
                ui.ctx.set(manual, ui.ctx.time + 3.)
            }
            let resume = ui.ctx.try_get::<f64>(manual).unwrap_or(0.);
            let n = active.unwrap_or(0);
            let last = ui.ctx.try_get::<usize>(id.with("last"));
            let follow = !old
                && l.sync_type != "UNSYNCED"
                && ui.ctx.time >= resume
                && (last != Some(n) || resume > 0.);
            let fade = (b.height() * 0.22).min(size * 2.7);
            ScrollArea::new()
                .id("lines")
                .motion(if synced && !self.extra.reduce && ui.ctx.time >= resume {
                    Tuning::new(0.34, 0.94)
                } else {
                    Tuning::new(0.17, 1.)
                })
                .height(b.height())
                .fade(fade, fade)
                .show(ui, |ui| {
                    ui.spacing = 0.;
                    ui.space(lead);
                    for (i, line) in l.lines.iter().enumerate() {
                        let r = row(ui, heights[i]);
                        if !ui.clip.intersects(&r) {
                            continue;
                        }
                        let (pressed, h) = if old {
                            (false, 0.)
                        } else {
                            let (response, h) = hit(ui, i, r, &line.words);
                            (response.clicked(), h)
                        };
                        if pressed && l.sync_type != "UNSYNCED" {
                            self.seek_active(
                                line.start_ms
                                    .saturating_add_signed(-offset),
                            );
                            ui.ctx.set(manual, 0.01f64)
                        }
                        let on = active == Some(i);
                        let lit = ui
                            .ctx
                            .animate_bool(id.with(("focus", i)), on, Tuning::new(0.64, 0.9))
                            .clamp(0., 1.);
                        let distance = ((r.center().y - b.center().y) / b.height()).abs();
                        let text = if line.words.trim().is_empty() {
                            "•  •  •"
                        } else {
                            &line.words
                        };
                        let layout = ui.layout_text(text, &style);
                        let (anchor, fraction) = match align {
                            TextAlign::Right => (b.right() - if big { width * 0.06 } else { 8. }, 1.),
                            TextAlign::Center => (b.center().x, 0.5),
                            TextAlign::Left => (b.left() + 6., 0.),
                        };
                        let origin = vec2(anchor, r.center().y);
                        let x = anchor - layout.size.x * fraction;
                        let at = vec2(x, r.center().y - layout.size.y * 0.5);
                        let scale = if self.extra.reduce || flat {
                            1.
                        } else {
                            1. + lit * 0.055
                        };
                        let mode = if self.extra.reduce { LyricMode::Line } else { self.extra.lyric_mode };
                        let sweep = on && mode != LyricMode::Line;
                        let shade = if l.sync_type == "UNSYNCED" {
                            WHITE
                        } else if flat {
                            let sung = active.is_some_and(|n| i < n);
                            match (sung, dark) {
                                (true, _) => Color::white(0.7),
                                (_, true) => Color::white(0.42),
                                _ => Color::black(0.62),
                            }
                            .lerp(WHITE, h)
                        } else {
                            let dim = if on { 0.39 } else { (0.42 - distance * 0.54).clamp(0.19, 0.42) };
                            let tint = song
                                .color
                                .map(Color::hex)
                                .unwrap_or(accent_color())
                                .lerp(WHITE, 0.80);
                            tint.fade(dim).lerp(WHITE, h * 0.24)
                        };
                        if sweep {
                            let length = interval(l, i, song.duration_ms);
                            let colors = [shade, Color::WHITE];
                            // Cache only the current line, not a timeline for the whole library.
                            let slot = ui.make_id("active-timing");
                            let key = slot.with((i, line.start_ms, length, line.words.as_ptr(), line.syllables.as_ptr()));
                            let timing = ui.ctx.try_get::<(Id, Rc<Timing>)>(slot)
                                .filter(|(stored, _)| *stored == key)
                                .map(|(_, t)| t)
                                .unwrap_or_else(|| {
                                    let t = Rc::new(estimate::for_line(l, i, song.duration_ms));
                                    ui.ctx.set(slot, (key, t.clone()));
                                    t
                                });
                            let sweep = timing.at(now, mode);
                            paint_sweep(ui, &layout, at, origin, scale, colors, l.is_rtl, &sweep, !self.extra.eco);
                            if let Some(ms) = sweep.repaint_ms.filter(|_| running) {
                                if ms > 0 {
                                    ui.ctx.request_repaint_after(Duration::from_millis(ms));
                                } else if !self.extra.eco {
                                    // The host already paces frames to vsync and the user's FPS limit.
                                    ui.ctx.request_repaint();
                                } else {
                                    ui.ctx.request_repaint_after(Duration::from_millis(33));
                                }
                            }
                        } else {
                            let color = shade.lerp(WHITE, lit.max(h * 0.50));
                            let soften = !on && active.is_some() && ui.ctx.time >= resume
                                && !self.extra.reduce && !self.extra.eco && ui.ctx.quality != Quality::Low;
                            if soften {
                                let radius = (size * (0.028 + distance * 0.10)).min(2.2)
                                    * (1. - h.max(lit));
                                ui.painter().text_soft(at, &layout, color, scale, origin, radius);
                            } else {
                                ui.painter().text_scaled(at, &layout, color, scale, origin);
                            }
                        }
                    }
                    ui.space(tail);
                });
            if follow {
                let y = (lead + heights[..n].iter().sum::<f32>() + (heights[n] - b.height()) * 0.5)
                    .max(0.);
                if last.is_none() {
                    set_scroll_offset(ui, "lines", vec2(0., y));
                    ui.ctx.request_repaint()
                } else {
                    scroll_to(ui, "lines", vec2(0., y))
                }
                ui.ctx.set(id.with("last"), n);
                ui.ctx.set(manual, 0f64)
            }
        });
    }
}
#[test]
fn interval_uses_server_end_and_bounds() {
    let mut l = lyrics::Lyrics::default();
    for start_ms in [0, 900, 2300] {
        l.lines.push(lyrics::LyricLine {
            start_ms,
            ..Default::default()
        })
    }
    l.lines[0].end_ms = Some(500);
    assert_eq!(interval(&l, 0, 5000), 500);
    assert_eq!(interval(&l, 1, 5000), 1400);
    assert_eq!(interval(&l, 2, 5000), 2700);
}

#[test]
fn untimed_letters_light_left_to_right() {
    let line = lyrics::LyricLine {
        start_ms: 100,
        words: "Air".into(),
        ..Default::default()
    };
    let timing = Timing::new(&line, 1000);
    assert_eq!(timing.at(100, LyricMode::Fill).glyph(1), (0., 0.));
    let middle = timing.at(575, LyricMode::Fill);
    assert_eq!((middle.glyph(0).0, middle.glyph(2).0), (1., 0.));
    assert!((middle.glyph(1).0 - 0.5).abs() < 0.001);
    assert!(middle.glyph(1).1 > 0.);
    let end = timing.at(1050, LyricMode::Fill);
    assert_eq!((end.glyph(0), end.glyph(2)), ((1., 0.), (1., 0.)));
    assert_eq!(end.repaint_ms, None);
}

#[test]
fn timed_clusters_respect_gaps_seeks_and_utf8() {
    let line = lyrics::LyricLine {
        start_ms: 100,
        words: "муза".into(),
        syllables: vec![
            lyrics::Syllable {
                start: 0,
                start_ms: 180,
                end_ms: Some(350),
            },
            lyrics::Syllable {
                start: "му".len(),
                start_ms: 480,
                end_ms: None,
            },
        ],
        ..Default::default()
    };
    let timing = Timing::new(&line, 900);
    let late = timing.at(680, LyricMode::Fill);
    assert_eq!(late.glyph(0).0, 1.);
    assert!((late.glyph(4).0 - 400. / 520.).abs() < 0.001);
    assert!(late.glyph(4).1 > 0.07);
    assert_eq!(late.glyph(6).0, 0.);
    let gap = timing.at(400, LyricMode::Fill);
    assert_eq!(gap.glyph(2), (1., 0.));
    assert_eq!(gap.glyph(4), (0., 0.));
    assert_eq!(gap.repaint_ms, Some(80));
    assert_eq!(timing.at(115, LyricMode::Fill).glyph(0), (0., 0.));
}

#[test]
fn words_light_up_whole_and_wait_for_the_next() {
    let mut line = lyrics::LyricLine { start_ms: 1000, words: "uh-uh да ну".into(), ..Default::default() };
    let cue = |start, start_ms| lyrics::Syllable { start, start_ms, end_ms: None };
    line.syllables = vec![cue(0, 1000), cue(3, 1200), cue(6, 1500), cue("uh-uh да ".len(), 2400)];
    let t = Timing::new(&line, 3000);
    assert_eq!(t.letters[0].word_start, t.letters[4].word_start);
    let at = t.at(1820, LyricMode::Word);
    assert_eq!((at.glyph(0).0, at.glyph(6).0, at.glyph(11).0), (1., 1., 0.));
    let at = t.at(1660, LyricMode::Word);
    assert_eq!((at.glyph(6).0, at.glyph(8).0), (0.5, 0.5));
    assert_eq!(t.at(900, LyricMode::Word).glyph(0).0, 0.);
    assert_eq!(t.at(9000, LyricMode::Word).repaint_ms, None);
    let kanji = lyrics::LyricLine { words: "夜に駆ける".into(), syllables: vec![cue(0, 1000), cue(3, 1300), cue(6, 1600)], ..line.clone() };
    let t = Timing::new(&kanji, 3000);
    assert_eq!(t.letters[1].word_start, 300.);
    assert_eq!(t.letters[2].word_start, 600.);
    line.syllables.clear();
    let t = Timing::new(&line, 3000);
    assert!(t.letters.is_sorted_by_key(|g| g.word_start as u64));
    assert!(t.letters.last().unwrap().word_start < 2700.);
}

#[test]
fn glow_stays_visible_without_delaying_the_cue() {
    let line = lyrics::LyricLine { words: "abcd".into(), end_ms: Some(2000), ..Default::default() };
    let timing = Timing::new(&line, 2000);
    for (time, byte) in [(300, 0), (1000, 2), (1600, 3)] {
        let sweep = timing.at(time, LyricMode::Fill);
        assert!(sweep.light(byte).fill < 1.);
        assert!(sweep.light(byte).glow > 0.1 || (byte > 0 && sweep.light(byte - 1).glow > 0.1));
    }
    let done = timing.at(2000, LyricMode::Fill);
    assert_eq!((done.light(3).glow, done.repaint_ms), (0., None));
}

#[test]
fn fast_and_sustained_words_keep_their_own_rhythm() {
    let cue = |start, start_ms| lyrics::Syllable { start, start_ms, end_ms: None };
    let line = lyrics::LyricLine {
        words: "dos dos".into(), syllables: vec![cue(0, 0), cue(4, 150)], ..Default::default()
    };
    let t = Timing::new(&line, 1200);
    assert_eq!(t.at(75, LyricMode::Fill).glyph(1).0, 0.5);
    assert_eq!(t.at(675, LyricMode::Fill).glyph(5).0, 0.5);
    assert_eq!(t.at(149, LyricMode::Word).glyph(2).0, 1.);
    assert_eq!(t.at(149, LyricMode::Fill).light(4).glow, 0.);
    assert!(t.at(150, LyricMode::Fill).light(2).glow > 0.5);
    assert!(t.at(675, LyricMode::Fill).light(5).lift > t.at(75, LyricMode::Fill).light(1).lift);
    let joined = lyrics::LyricLine { words: "a\u{301} b".into(), ..Default::default() };
    assert_eq!(Timing::new(&joined, 1000).letters.len(), 2);
}

#[test]
fn lyric_adjustments_are_saved_per_song() {
    let mut prefs = crate::model::Extras::default();
    prefs.offset = 100;
    prefs.song_offsets.insert("one".into(), -400);
    let saved = serde_json::to_string(&prefs).unwrap();
    let prefs: crate::model::Extras = serde_json::from_str(&saved).unwrap();
    assert_eq!(prefs.lyric_offset("one"), -300);
    assert_eq!(prefs.lyric_offset("two"), 100);
    assert_eq!(prefs.lyric_timing("one", -2000, 100), (-300, 0));
    let mut prefs = prefs;
    prefs.offset = -200;
    assert_eq!(prefs.lyric_timing("two", -1800, 100), (-2000, 0));
    assert_eq!(prefs.lyric_timing("three", 0, 100), (-200, 0));
    prefs.offset = 0;
    assert_eq!(prefs.lyric_timing("one", -2000, 100), (-400, 0));
    assert_eq!(prefs.lyric_timing("two", -2000, 100), (-2000, 100));
}

#[test]
fn lyric_clock_interpolates_but_stops_on_pause_stall_and_seek() {
    let mut c = LyricClock::update(None, 1000, 0., true);
    for i in 1..=12 {
        c = LyricClock::update(Some(c), 1000, i as f64 / 60., true);
        assert!(c.shown > 1000. && c.shown <= 1035.);
    }
    c = LyricClock::update(Some(c), 1000, 0.21, false);
    assert_eq!(c.shown, 1000.);
    c = LyricClock::update(Some(c), 7100, 0.23, true);
    assert_eq!(c.shown, 7100.);
    c = LyricClock::update(Some(c), 500, 0.25, true);
    assert_eq!(c.shown, 500.);
}

#[test]
#[ignore = "requires a graphics adapter"]
fn glow_follows_the_ink_and_leaves_spaces_dark() {
    struct Mask(bool);
    impl App for Mask {
        fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
            let a = ctx.screen;
            ctx.background().fill(a, 0., Color::BLACK);
            if !self.0 {
                return;
            }
            region(ctx, "glow", a, |ui| {
                let layout = ui.layout_text("I", &TextStyle::new(40.).weight(Weight::Black));
                for x in [36., 124.] {
                    let at = vec2(x, 40.) - layout.size * 0.5;
                    ui.painter().text_glow(at, &layout, Color::WHITE, 1., at, |_| (1., 0.));
                }
            });
        }
    }
    let mut host = rust_glass::headless::Headless::new(160, 80, 1.).unwrap();
    host.settle(&mut Mask(false), 0.2);
    let background = host.pixels().to_vec();
    host.settle(&mut Mask(true), 0.2);
    let pixels = host.pixels();
    let peak = |x: usize| (0..80).map(|y| {
        let index = (160 * y + x) * 4;
        pixels[index].abs_diff(background[index])
    }).max().unwrap();
    assert!(peak(36) > peak(45) && peak(45) > 0);
    assert_eq!(peak(80), 0);
    assert_eq!(peak(36), peak(124));
}

#[test]
#[ignore = "requires a graphics adapter"]
fn render_lyric_progress() {
    struct Demo;
    impl App for Demo {
        fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
            let a = ctx.screen;
            ctx.background().fill(a, 0., Color::hex(0x191927));
            region(ctx, "controls", a, |ui| {
                for (i, glyph) in [Icon::Shuffle, Icon::Repeat, Icon::RepeatOne, Icon::Shuffle]
                    .into_iter()
                    .enumerate()
                {
                    icon(
                        ui,
                        i,
                        rect(133. + i as f32 * 56., 10., 38., 38.),
                        glyph,
                        "",
                        i >= 2,
                    );
                }
                let line = lyrics::LyricLine {
                    words: "Spotirust".into(),
                    ..Default::default()
                };
                let layout = ui.layout_text(&line.words, &TextStyle::new(44.).weight(Weight::Bold));
                let timing = Timing::new(&line, 1000);
                for (i, ms) in [0, 320, 480, 900].into_iter().enumerate() {
                    let p = vec2(236., 92. + 65. * i as f32);
                    paint_sweep(ui, &layout, p - layout.size * 0.5, p, 1.,
                        [WHITE.fade(0.39), Color::WHITE], false, &timing.at(ms, LyricMode::Fill), true);
                }
                let style = TextStyle::new(21.).weight(Weight::Bold).wrap(258.);
                for (i, words) in ["Inicio de la prueba", "Primera línea de ejemplo",
                    "Así se ilumina cada palabra al avanzar", "Siguiente frase de ejemplo", "Fin de la prueba"]
                    .into_iter().enumerate()
                {
                    let layout = ui.layout_text(words, &style);
                    let at = vec2(500., [20., 73., 133., 219., 292.][i]);
                    if i == 2 {
                        let sample = lyrics::LyricLine { words: words.into(), ..Default::default() };
                        paint_sweep(ui, &layout, at, at, 1.07, [WHITE.fade(0.4), Color::WHITE],
                            false, &Timing::new(&sample, 1000).at(470, LyricMode::Fill), true);
                    } else {
                        ui.painter().text_soft(at, &layout, WHITE.fade(0.35), 1., at, 1.2);
                    }
                }
            });
        }
    }
    let mut host = rust_glass::headless::Headless::new(800, 340, 1.).unwrap();
    host.settle(&mut Demo, 0.5);
    let frame = host.pixels();
    if let Some(path) = std::env::var_os("SPOTIRUST_TEST_PREVIEW") {
        image::save_buffer(path, &frame, 800, 340, image::ColorType::Rgba8).unwrap();
    }
    // Measure the bright strokes themselves. Total panel luminance also
    // includes the halo, which intentionally fades before the line ends.
    let lit_pixels = |y: usize| {
        frame[800 * 4 * y..800 * 4 * (y + 60)]
            .chunks_exact(800 * 4)
            .flat_map(|row| row[..472 * 4].chunks_exact(4))
            .filter(|p| p[0] >= 210)
            .count()
    };
    let samples = [62, 127, 192, 257].map(lit_pixels);
    assert_eq!(samples[0], 0);
    assert!(samples.windows(2).all(|pair| pair[0] < pair[1]), "{samples:?}");
}
