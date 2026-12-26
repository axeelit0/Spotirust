//! Optional personal Server backend. Each lookup uses a private child process
//! and anonymous pipes. No listening port, shared account, or resident daemon.
use super::providers::{Attempt, Miss};
use super::{LyricLine, Lyrics, Syllable};
use crate::{login, user_data};
use serde_json::Value;
use std::io::{IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

pub const SERVICE: &str = "--spotirust-lyrics-service";
static DESKTOP: AtomicBool = AtomicBool::new(false);
static STATE: AtomicU8 = AtomicU8::new(0);
static LOOKUPS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub fn enable_desktop() {
    DESKTOP.store(true, Ordering::Relaxed);
}

fn path() -> std::path::PathBuf {
    user_data::data_dir().join("lyrics-server.json")
}

pub fn configured() -> bool {
    path().is_file()
}

pub fn valid_key(key: &str) -> bool {
    key.strip_prefix("sl_sk_").is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 512
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

pub fn configure(key: Option<&str>) -> bool {
    let saved = match key {
        Some(k) if valid_key(k) => login::write_private(&path(), &k).is_ok(),
        None => std::fs::remove_file(path()).is_ok() || !configured(),
        _ => false,
    };
    if saved {
        STATE.store(0, Ordering::Relaxed);
    }
    saved
}

pub fn rejected() -> bool {
    STATE.load(Ordering::Relaxed) == 1
}

pub(super) fn available() -> bool {
    DESKTOP.load(Ordering::Relaxed) && !rejected() && configured()
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

async fn get(id: &str) -> Result<Vec<u8>, u8> {
    let (secret, _): (String, _) = login::read_private(&path()).map_err(|_| 1u8)?;
    if !valid_key(&secret) {
        return Err(1);
    }
    let client = crate::proxy::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| 2u8)?;
    let response = client
        .get(format!("https://api.spicylyrics.org/v1/lyrics/{id}"))
        .bearer_auth(secret)
        .send()
        .await
        .map_err(|_| 2u8)?;
    match response.status().as_u16() {
        401 | 403 => Err(1),
        404 | 204 => Err(4),
        429 => Err(3),
        200 => super::providers::bounded(response).await.ok_or(2),
        _ => Err(2),
    }
}

/// One private request on the owner's machine. The secret never crosses IPC.
pub fn serve() -> u8 {
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        return 2;
    }
    let mut id = String::new();
    if std::io::stdin().take(23).read_to_string(&mut id).is_err() || !valid_id(&id) {
        return 2;
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 2;
    };
    match rt.block_on(get(&id)) {
        Ok(bytes) => {
            if std::io::stdout().write_all(&bytes).is_ok() {
                0
            } else {
                2
            }
        }
        Err(status) => status,
    }
}

pub(super) async fn lookup(id: &str) -> Attempt {
    if !valid_id(id) || !available() {
        return Err(Miss::Failed);
    }
    // Keep at most one backend alive even if the user skips several tracks.
    // A cancelled lookup waiting for the permit never launches a process.
    let permit = LOOKUPS.acquire().await.map_err(|_| Miss::Failed)?;
    if rejected() {
        return Err(Miss::Failed);
    }
    let request = id.to_owned();
    let output = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut cmd = Command::new(std::env::current_exe().ok()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .arg(SERVICE)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let sent = child.stdin.take()?.write_all(request.as_bytes());
        let reply = child.wait_with_output().ok()?;
        sent.ok()?;
        Some(reply)
    })
    .await
    .ok()
    .flatten()
    .ok_or(Miss::Failed)?;
    match output.status.code().ok_or(Miss::Failed)? {
        0 => parse(
            &serde_json::from_slice(&output.stdout).map_err(|_| Miss::Failed)?,
            id,
        )
        .ok_or(Miss::Failed),
        4 => Err(Miss::Absent),
        1 => {
            STATE.store(1, Ordering::Relaxed);
            Err(Miss::Failed)
        }
        3 => {
            super::providers::backoff(super::providers::Source::Spicy);
            Err(Miss::Failed)
        }
        _ => Err(Miss::Failed),
    }
}

fn ms(value: &Value) -> Option<u64> {
    let seconds = value.as_f64()?;
    (0.0..=86400.)
        .contains(&seconds)
        .then(|| (seconds * 1000.).round() as u64)
}

fn parse(json: &Value, id: &str) -> Option<Lyrics> {
    let body = json.get("Body")?;
    if body["ids"]["spotify"]
        .as_str()
        .or_else(|| body["id"].as_str())?
        != id
    {
        return None;
    }
    let source = body["source"].as_str().unwrap_or("unknown");
    let mut out = Lyrics {
        provider: Some("Spicy Lyrics".into()),
        provider_display_name: Some(if source == "spicy_lyrics" {
            "Spicy Lyrics".into()
        } else {
            format!(
                "Spicy Lyrics · {}",
                source.chars().take(48).collect::<String>()
            )
        }),
        ..Default::default()
    };
    if source == "spicy_lyrics" {
        for role in ["Uploader", "Maker"] {
            let item = &body["UploadAttribution"][role];
            if item.is_null() && role == "Maker" {
                continue;
            }
            let name: String = item["username"].as_str()?.chars().take(64).collect();
            let url = reqwest::Url::parse(item["url"].as_str()?).ok()?;
            if name.trim().is_empty() || url.scheme() != "https" || url.host_str().is_none() {
                return None;
            }
            let credit = (name, url.to_string());
            if !out.credits.contains(&credit) {
                out.credits.push(credit);
            }
        }
    }
    let timed = match body["Type"].as_str()? {
        "Syllable" | "Line" => true,
        "Static" => false,
        _ => return None,
    };
    out.sync_type = if timed { "LINE_SYNCED" } else { "UNSYNCED" }.into();
    for row in body[if timed { "Content" } else { "Lines" }]
        .as_array()?
        .iter()
        .take(2048)
    {
        if row["Type"] == "Interlude" {
            continue;
        }
        let lead = row.get("Lead").unwrap_or(row);
        let mut l = LyricLine::default();
        if let Some(parts) = lead["Syllables"].as_array() {
            let mut join = true;
            for part in parts {
                let text = part["Text"].as_str()?;
                if !join && !l.words.ends_with(' ') && !text.starts_with(' ') {
                    l.words.push(' ');
                }
                l.syllables.push(Syllable {
                    start: l.words.len(),
                    start_ms: ms(&part["StartTime"])?,
                    end_ms: ms(&part["EndTime"]),
                });
                l.words.push_str(text);
                join = part["IsPartOfWord"].as_bool().unwrap_or(false);
            }
        } else {
            l.words = lead["Text"]
                .as_str()
                .or_else(|| lead.as_str())
                .unwrap_or_default()
                .into();
        }
        if l.words.trim().is_empty() {
            continue;
        }
        if timed {
            l.start_ms = ms(&lead["StartTime"])
                .or_else(|| ms(&row["StartTime"]))
                .or_else(|| l.syllables.first().map(|s| s.start_ms))?;
            l.end_ms = ms(&lead["EndTime"]).or_else(|| ms(&row["EndTime"]));
        }
        out.lines.push(l);
    }
    (!out.lines.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn windows_protects_the_personal_key_on_disk() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spotirust-test-{}-{stamp}.json",
            std::process::id()
        ));
        let dummy = "sl_sk_offline_test";
        login::write_private(&path, &dummy).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let result = login::read_private::<String>(&path);
        std::fs::remove_file(path).unwrap();
        assert_eq!(result.unwrap().0, dummy);
        assert!(!bytes
            .windows(dummy.len())
            .any(|part| part == dummy.as_bytes()));
    }

    #[test]
    fn native_backend_accepts_only_personal_server_keys() {
        assert!(!valid_key("sl_pk_example"));
        assert!(!valid_key("sl_sk_"));
        assert!(!valid_key("sl_sk_demo\nother"));
        assert!(valid_key("sl_sk_example"));
    }
    #[test]
    fn handles_line_and_plain_sources_and_checks_the_spotify_id() {
        let mut reply = serde_json::json!({"Body":{"id":"other","ids":{"spotify":"track"},
            "source":"apple_music","Type":"Line","Content":[{"Text":"Luna","StartTime":0.2,"EndTime":1.8}]}});
        let line = parse(&reply, "track").unwrap();
        assert_eq!(line.lines[0].end_ms, Some(1800));
        assert!(line.credits.is_empty());
        assert!(parse(&reply, "other").is_none());
        reply["Body"]["Type"] = "Static".into();
        reply["Body"]["Lines"] = serde_json::json!(["Dia"]);
        let plain = parse(&reply, "track").unwrap();
        assert_eq!(plain.sync_type, "UNSYNCED");
        assert_eq!(plain.lines[0].words, "Dia");
    }

    #[test]
    fn verify_id_seconds_attribution_and_syllable_joining() {
        let response = serde_json::json!({"Body":{"id":"a","Type":"Syllable","source":"spicy_lyrics",
        "UploadAttribution":{"Uploader":{"username":"demo","url":"https://spicylyrics.org/"}},
        "Content":[{"Lead":{"Syllables":[
            {"Text":"Lu","StartTime":1.25,"EndTime":1.5,"IsPartOfWord":true},
            {"Text":"na","StartTime":1.5,"EndTime":1.7},
            {"Text":"azul","StartTime":1.8,"EndTime":2.4}
        ]}}]}});
        assert!(parse(&response, "b").is_none());
        let result = parse(&response, "a").unwrap();
        assert_eq!(result.lines[0].words, "Luna azul");
        assert_eq!(result.lines[0].syllables[2].start_ms, 1800);
        assert_eq!(result.credits.len(), 1);
    }
}
