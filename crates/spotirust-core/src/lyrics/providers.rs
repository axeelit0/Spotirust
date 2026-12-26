//! On-demand lookups. Keep the highest ranked source and check its timing.
use super::*;
use crate::catalog::Track;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 1024 * 1024;
const GOOD: u8 = 91;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Provider {
    #[default]
    Auto,
    Spotify,
    Musixmatch,
    Better,
    Lrclib,
    Spicy,
}

impl Provider {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Spotify,
        Self::Musixmatch,
        Self::Better,
        Self::Lrclib,
        Self::Spicy,
    ];

    fn allows(self, source: Source) -> bool {
        match self {
            Self::Auto => true,
            Self::Spotify | Self::Musixmatch => source == Source::Spotify,
            Self::Better => matches!(source, Source::Better | Source::Qq),
            Self::Lrclib => source == Source::Lrclib,
            Self::Spicy => source == Source::Spicy,
        }
    }

    fn matches_credit(self, lyrics: &Lyrics) -> bool {
        self != Self::Musixmatch
            || [
                lyrics.provider.as_deref(),
                lyrics.provider_display_name.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|name| name.trim().eq_ignore_ascii_case("musixmatch"))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Miss {
    Absent,
    Failed,
}
pub(super) type Attempt = Result<Lyrics, Miss>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Spotify,
    Spicy,
    Better,
    Lrclib,
    Qq,
}

static RETRY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(super) fn backoff(source: Source) {
    RETRY[source as usize].store(now() + 60, Ordering::Relaxed);
}

pub(super) async fn bounded(mut response: reqwest::Response) -> Option<Vec<u8>> {
    if !response.status().is_success()
        || response.content_length().is_some_and(|s| s > LIMIT as u64)
    {
        return None;
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > LIMIT {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    Some(data)
}

fn query(source: Source, t: &Track) -> Option<reqwest::Url> {
    let artist = t.artists.first().map_or(&t.artist_names, |a| &a.name);
    if t.title.is_empty() || artist.is_empty() {
        return None;
    }
    let album = t.album.as_ref().map_or("", |a| &a.name);
    let secs = (t.duration_ms.saturating_add(500) / 1000).to_string();
    let (base, keys) = match source {
        Source::Better => (
            "https://api.betterlyrics.org/getLyrics",
            ["s", "a", "al", "d"],
        ),
        Source::Qq => (
            "https://api.betterlyrics.org/qq/getLyrics",
            ["s", "a", "al", "d"],
        ),
        Source::Lrclib => (
            "https://lrclib.net/api/get",
            ["track_name", "artist_name", "album_name", "duration"],
        ),
        _ => return None,
    };
    reqwest::Url::parse_with_params(
        base,
        keys.into_iter()
            .zip([t.title.as_str(), artist, album, &secs]),
    )
    .ok()
}

fn decode(source: Source, data: &Value, track: &Track) -> Option<Lyrics> {
    if let Some(duration) = data["duration"].as_f64() {
        if track.duration_ms > 0 && (track.duration_ms as f64 - duration * 1000.).abs() > 3500. {
            return None;
        }
    }
    // Reject a different edition even when a text search returned a near match.
    if let Some(title) = data["trackName"].as_str() {
        let version = |s: &str| {
            let name = s.to_lowercase();
            [
                "remix",
                "live",
                "acoustic",
                "sped up",
                "slowed",
                "instrumental",
                "radio edit",
            ]
            .map(|tag| name.contains(tag))
        };
        if version(title) != version(&track.title) {
            return None;
        }
    }
    let (mut l, name) = match source {
        Source::Better => (formats::ttml(data["ttml"].as_str()?)?, "Better Lyrics"),
        Source::Qq => (
            formats::qrc(data["lyrics"].as_str()?)?,
            "Better Lyrics · QQ",
        ),
        Source::Lrclib => return parse_lrclib(data),
        _ => return None,
    };
    l.provider_display_name = Some(name.into());
    Some(l)
}

async fn public(source: Source, api: &ApiClient, t: &Track) -> Attempt {
    let url = query(source, t).ok_or(Miss::Failed)?;
    let response = api
        .public_http()
        .get(url)
        .header("User-Agent", LRCLIB_AGENT)
        .send()
        .await
        .map_err(|_| Miss::Failed)?;
    if matches!(response.status().as_u16(), 404 | 204) {
        return Err(Miss::Absent);
    }
    if response.status().as_u16() == 429 {
        backoff(source);
        if matches!(source, Source::Better | Source::Qq) {
            backoff(Source::Better);
            backoff(Source::Qq);
        }
        return Err(Miss::Failed);
    }
    let body = bounded(response).await.ok_or(Miss::Failed)?;
    let data: Value = serde_json::from_slice(&body).map_err(|_| Miss::Failed)?;
    if data
        .get("error")
        .is_some_and(|e| !e.is_null() && e != false)
    {
        return Err(Miss::Failed);
    }
    decode(source, &data, t).ok_or(Miss::Absent)
}

fn valid_times(l: &LyricLine, end: u64) -> bool {
    let mut previous: Option<&Syllable> = None;
    for c in &l.syllables {
        if c.start >= l.words.len()
            || !l.words.is_char_boundary(c.start)
            || c.start_ms < l.start_ms
            || c.start_ms >= end
            || c.end_ms.is_some_and(|t| t <= c.start_ms)
            || previous.is_some_and(|p| p.start_ms >= c.start_ms || p.start >= c.start)
        {
            return false;
        }
        previous = Some(c);
    }
    true
}

fn mask(c: char) -> bool {
    matches!(c, '*' | '•' | '＊' | '█' | '-' | '—')
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && !mask(c)))
        .filter(|w| !w.is_empty())
}

fn hidden(w: &str) -> bool {
    if w.starts_with('*') && w.ends_with('*') && w.trim_matches('*').chars().any(char::is_alphabetic) {
        return false;
    }
    w.contains(['*', '•', '＊', '█']) || w.contains("--") || w.contains('—')
}

fn masked_word(text: &str) -> bool {
    tokens(text).any(hidden)
}

// Require the same surrounding words and visible letters. Never guess a missing word.
fn complete_line(line: &mut LyricLine, sources: &[Vec<String>]) {
    let words: Vec<_> = tokens(&line.words).collect();
    let gaps = words.iter().filter(|w| hidden(w)).count();
    if words.len() < gaps + 2 || gaps > 8 { return; }
    let mut edits = Vec::new();
    for (i, &word) in words.iter().enumerate().filter(|(_, w)| hidden(w)) {
        let prefix = word.split(mask).next().unwrap().to_lowercase();
        let suffix = word.rsplit(mask).next().unwrap().to_lowercase();
        let mut found: Option<&str> = None;
        for text in sources.iter().flatten() {
            let mut other = tokens(text);
            let mut replacement = None;
            let matches = words.iter().enumerate().all(|(j, w)| {
                let Some(candidate) = other.next() else { return false };
                if i == j { replacement = Some(candidate); }
                w.eq_ignore_ascii_case(candidate) || hidden(w) ||
                    (!w.is_ascii() && w.to_lowercase() == candidate.to_lowercase())
            });
            if !matches || other.next().is_some() { continue; }
            let Some(candidate) = replacement.filter(|w| !hidden(w) && w.chars().all(char::is_alphabetic)) else { continue };
            let lower = candidate.to_lowercase();
            if !lower.starts_with(&prefix) || !lower.ends_with(&suffix) || lower.len() <= prefix.len() + suffix.len() { continue; }
            if found.is_some_and(|prev| prev.to_lowercase() != lower) {
                found = None;
                break;
            }
            found = Some(candidate);
        }
        if let Some(new) = found {
            let at = word.as_ptr() as usize - line.words.as_ptr() as usize;
            if line.syllables.iter().filter(|c| (at..at + word.len()).contains(&c.start)).count() > 1 {
                continue;
            }
            edits.push((at, at + word.len(), new));
        }
    }
    for (start, end, new) in edits.into_iter().rev() {
        // Keep all timestamps and move UTF-8 byte positions with the edited text.
        for cue in &mut line.syllables {
            if cue.start >= end {
                cue.start = cue.start - (end - start) + new.len();
            } else if cue.start > start {
                cue.start = start;
            }
        }
        line.words.replace_range(start..end, new);
    }
}

/// Reject bad recordings, preserve the line if only its sub-timings are broken.
fn score(source: Source, l: &mut Lyrics, duration: u64) -> Option<u8> {
    if l.lines.len() > 2048 || l.lines.iter().any(|r| r.words.len() > 4096) {
        return None;
    }
    if l.lines.is_empty() {
        return Some(5);
    }
    let timed = l.sync_type != "UNSYNCED";
    if timed
        && (!l.lines.is_sorted_by_key(|r| r.start_ms)
            || (duration > 0 && l.lines.last()?.start_ms > duration.saturating_add(2500)))
    {
        return None;
    }
    l.is_rtl |= l
        .lines
        .iter()
        .flat_map(|r| r.words.chars())
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c));
    let mut total = 0usize;
    let mut marked = 0usize;
    let mut faults = 0usize;
    for i in 0..l.lines.len() {
        let next = l
            .lines
            .get(i + 1)
            .map_or(if duration == 0 { u64::MAX } else { duration }, |r| {
                r.start_ms
            });
        let row = &mut l.lines[i];
        if row.words.trim().is_empty() {
            continue;
        }
        total += 1;
        if !timed {
            continue;
        }
        row.end_ms = row
            .end_ms
            .filter(|&t| t > row.start_ms)
            .map(|t| t.min(next));
        let end = row.end_ms.unwrap_or(next);
        let rushed = row
            .syllables
            .windows(2)
            .filter(|pair| pair[1].start_ms.saturating_sub(pair[0].start_ms) < 35)
            .count();
        if end <= row.start_ms || !valid_times(row, end) || rushed * 2 > row.syllables.len() {
            faults += 1;
            row.syllables.clear();
        }
        let words = row.words.split_whitespace().count().max(1);
        marked += (row.syllables.len() * 100 / words).min(100);
    }
    if total == 0 {
        return None;
    }
    if !timed {
        return Some(15);
    }
    let exact = matches!(source, Source::Spotify | Source::Spicy);
    let coverage = marked / total;
    let sync = if coverage > 0 { 35 } else { 15 };
    let matching = if exact { 25 } else { 21 };
    let coherent = 15 * (total - faults) / total;
    Some((sync + matching + coverage / 5 + coherent + 5) as u8)
}

#[derive(Default)]
struct Candidates {
    best: Option<(u8, Lyrics)>,
    complete: bool,
    others: Vec<Lyrics>,
}
impl Candidates {
    fn add(&mut self, source: Source, candidate: Option<Lyrics>, duration: u64) {
        if let Some(mut lyrics) = candidate {
            if let Some(rank) = score(source, &mut lyrics, duration) {
                if self.best.as_ref().is_none_or(|(best, _)| rank > *best) {
                    let Some((_, previous)) = self.best.replace((rank, lyrics)) else { return };
                    lyrics = previous;
                }
                self.others.push(lyrics);
            }
        }
    }
    fn good(&self) -> bool {
        self.best.as_ref().is_some_and(|(score, l)| *score >= GOOD &&
            (!self.complete || !l.lines.iter().any(|r| masked_word(&r.words))))
    }
    fn finish(self) -> Option<Lyrics> {
        let (_, mut lyrics) = self.best?;
        lyrics.correction_ms = alignment::estimate(&lyrics, &self.others);
        if self.complete && lyrics.lines.iter().any(|l| masked_word(&l.words)) {
            let sources: Vec<Vec<String>> = self.others.into_iter()
                .map(|other| other.lines.into_iter().map(|line| line.words).collect()).collect();
            for line in &mut lyrics.lines {
                if masked_word(&line.words) { complete_line(line, &sources); }
            }
        }
        Some(lyrics)
    }
}

pub async fn load_for_track(
    api: &ApiClient,
    uri: &str,
    known: Option<&Track>,
) -> Result<Lyrics, SpotifyError> {
    load_selected(api, uri, known, Provider::Auto, true).await
}

fn failure(incomplete: bool) -> SpotifyError {
    if incomplete {
        SpotifyError::Status {
            status: 503,
            body: "Lyrics lookup incomplete".into(),
        }
    } else {
        SpotifyError::Status {
            status: 404,
            body: "No matching lyrics".into(),
        }
    }
}

pub async fn load_selected(
    api: &ApiClient,
    uri: &str,
    known: Option<&Track>,
    provider: Provider,
    complete: bool,
) -> Result<Lyrics, SpotifyError> {
    use Source::*;
    let id = uri.strip_prefix("spotify:track:").unwrap_or(uri);
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(failure(false));
    }
    let duration = known.map_or(0, |t| t.duration_ms);
    let mut best = Candidates { complete: complete && provider == Provider::Auto, ..Default::default() };
    let mut incomplete = false;
    let ready = |source: Source| RETRY[source as usize].load(Ordering::Relaxed) <= now();
    let run = async {
        let spotify = async {
            if !provider.allows(Spotify) {
                return Err(Miss::Absent);
            }
            match tokio::time::timeout(Duration::from_millis(1800), load_spotify(api, uri)).await {
                Ok(Ok(l)) if !l.lines.is_empty() && provider.matches_credit(&l) => Ok(l),
                Ok(Ok(_))
                | Ok(Err(SpotifyError::Status {
                    status: 404 | 204, ..
                })) => Err(Miss::Absent),
                _ => Err(Miss::Failed),
            }
        };
        let personal = async {
            if !provider.allows(Spicy) || (provider == Provider::Auto && !spicy::available()) {
                return Err(Miss::Absent);
            }
            if !ready(Spicy) {
                return Err(Miss::Failed);
            }
            tokio::time::timeout(Duration::from_millis(3200), spicy::lookup(id))
                .await
                .unwrap_or(Err(Miss::Failed))
        };
        let (primary, personal) = tokio::join!(spotify, personal);
        for (source, result) in [(Spicy, personal), (Spotify, primary)] {
            incomplete |= matches!(result, Err(Miss::Failed));
            best.add(source, result.ok(), duration);
        }
        let public_sources = [Better, Lrclib, Qq];
        if !public_sources.iter().any(|&s| provider.allows(s)) {
            return;
        }
        let loaded;
        let t = if let Some(track) = known {
            track
        } else {
            let Ok(t) = load_track(&Pathfinder::new(api.clone()), uri).await else {
                incomplete = true;
                return;
            };
            loaded = t;
            &loaded
        };
        let lookup = |source| async move {
            if !provider.allows(source) {
                return Err(Miss::Absent);
            }
            if !ready(source) {
                return Err(Miss::Failed);
            }
            tokio::time::timeout(Duration::from_millis(1450), public(source, api, t))
                .await.unwrap_or(Err(Miss::Failed))
        };
        let (better, lrc) = tokio::join!(lookup(Better), lookup(Lrclib));
        for (source, candidate) in [(Better, better), (Lrclib, lrc)] {
            incomplete |= matches!(candidate, Err(Miss::Failed));
            best.add(source, candidate.ok(), t.duration_ms);
        }
        if !best.good() && best.others.len() < 2 {
            let candidate = lookup(Qq).await;
            incomplete |= matches!(candidate, Err(Miss::Failed));
            best.add(Qq, candidate.ok(), t.duration_ms);
        }
    };
    let timed_out = tokio::time::timeout(Duration::from_secs(6), run)
        .await
        .is_err();
    best.finish()
        .ok_or_else(|| failure(incomplete || timed_out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ambiguous_or_unrelated_words_stay_masked() {
        let mut line = LyricLine { words: "Hoy n***a azul".into(), ..Default::default() };
        complete_line(&mut line, &[vec!["Hoy naranja verde".into(), "Hoy rama azul".into()]]);
        assert_eq!(line.words, "Hoy n***a azul");
        complete_line(&mut line, &[vec!["Hoy naranja azul".into(), "Hoy nueva azul".into()]]);
        assert_eq!(line.words, "Hoy n***a azul");
    }

    #[test]
    fn masks_keep_search_open_and_lrc_offsets_follow_words() {
        assert!(masked_word("a (N***as), b"));
        assert!(masked_word("n*gga"));
        assert!(masked_word("n---a"));
        assert!(masked_word("a ••••• b"));
        assert!(!masked_word("normal *text*"));
        for enabled in [false, true] {
            let mut best = Candidates { complete: enabled, ..Default::default() };
            best.add(Source::Lrclib, parse_lrc(false, "Hoy naranja azul".as_bytes()), 90000);
            best.add(Source::Spotify, parse_lrc(true, b"[00:01.00]<00:01.00>Hoy <00:02.00>n***a, <00:03.00>azul"), 90000);
            let line = best.finish().unwrap().lines.remove(0);
            assert_eq!(line.words, if enabled { "Hoy naranja, azul" } else { "Hoy n***a, azul" });
            assert_eq!(line.syllables[2].start_ms, 3000);
            assert_eq!(&line.words[line.syllables[2].start..], "azul");
        }
        let l = parse_lrc(true, b"[00:01.00]<00:01.00>Sol <00:02.00>azul\n[offset:-300]").unwrap();
        assert_eq!(l.lines[0].start_ms, 1300);
        assert_eq!(l.lines[0].syllables[1].start_ms, 2300);
        let l = parse_lrc(true, b"[offset:+300]\n[00:00.10]Sol").unwrap();
        assert_eq!(l.lines[0].start_ms, 0);
    }

    #[test]
    fn manual_modes_do_not_fall_back_to_another_service() {
        use Source::*;
        for s in [Spotify, Spicy, Better, Lrclib, Qq] {
            assert!(Provider::Auto.allows(s));
            assert_eq!(Provider::Spotify.allows(s), s == Spotify);
            assert_eq!(Provider::Musixmatch.allows(s), s == Spotify);
            assert_eq!(Provider::Spicy.allows(s), s == Spicy);
            assert_eq!(Provider::Lrclib.allows(s), s == Lrclib);
            assert_eq!(Provider::Better.allows(s), matches!(s, Better | Qq));
        }
        let mut l = Lyrics::default();
        assert!(!Provider::Musixmatch.matches_credit(&l));
        l.provider_display_name = Some("Musixmatch".into());
        assert!(Provider::Musixmatch.matches_credit(&l));
        assert!(matches!(
            failure(true),
            SpotifyError::Status { status: 503, .. }
        ));
        assert!(matches!(
            failure(false),
            SpotifyError::Status { status: 404, .. }
        ));
    }
    #[test]
    fn ranking_rejects_bad_recordings_and_keeps_real_timings() {
        let t = Track {
            title: "Sol".into(),
            artist_names: "Demo".into(),
            duration_ms: 90000,
            ..Default::default()
        };
        assert!(decode(
            Source::Lrclib,
            &json!({"duration":94,"syncedLyrics":"[00:02]Sol"}),
            &t
        )
        .is_none());
        assert!(decode(
            Source::Lrclib,
            &json!({"trackName":"Sol (Live)","syncedLyrics":"[00:02]Sol"}),
            &t
        )
        .is_none());
        let mut best = Candidates::default();
        best.add(Source::Spotify, parse_lrc(true, b"[00:01]Luna azul"), 90000);
        assert!(!best.good());
        let l = decode(Source::Better, &json!({"ttml":"<tt><p begin='1s' end='4s'><span begin='1s'>Luna</span> <span begin='2s'>azul</span></p></tt>"}), &t).unwrap();
        best.add(Source::Better, Some(l), 90000);
        assert!(best.good());
        let mut bad = best.best.unwrap().1;
        bad.lines[0].syllables[0].start = 999;
        assert!(score(Source::Better, &mut bad, 90000).unwrap() < GOOD);
        assert!(bad.lines[0].syllables.is_empty());
    }
    #[test]
    fn local_ids_never_reach_remote_providers() {
        let id = "spotify:local:artist:album:title:90";
        let api = ApiClient::new("");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert!(rt.block_on(load_for_track(&api, id, None)).is_err());
    }
}
