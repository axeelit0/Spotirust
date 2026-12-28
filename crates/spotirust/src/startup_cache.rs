//! One short-lived preview per page. The live request always runs and wins.
use super::{cover_cache, Page, Route};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const LIMIT: u64 = 2 * 1024 * 1024;
const TTL: u64 = 12 * 60 * 60;
static GENERATION: AtomicU64 = AtomicU64::new(0);
static WRITER: Mutex<()> = Mutex::new(());

fn path(name: &str) -> PathBuf {
    cover_cache::dir().with_file_name(format!("{name}-v1.json"))
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn clear() {
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::AcqRel);
    for name in ["home", "library", "avatar"] {
        let _ = fs::remove_file(path(name));
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: &[u8], user: &str, language: usize) -> Option<T> {
    let (owner, lang, page): (String, usize, T) = serde_json::from_slice(data).ok()?;
    (!user.is_empty() && owner == user && lang == language).then_some(page)
}

pub fn load(user: &str, language: usize, route: &Route) -> Option<Page> {
    let file = match route {
        Route::Home(id) if id.is_empty() => path("home"),
        Route::Library(id) if id.is_empty() => path("library"),
        Route::Profile => path("avatar"),
        _ => return None,
    };
    let meta = fs::metadata(&file).ok()?;
    if meta.len() > LIMIT || meta.modified().ok()?.elapsed().ok()?.as_secs() > TTL {
        return None;
    }
    let bytes = fs::read(file).ok()?;
    match route {
        Route::Home(_) => decode(&bytes, user, language).map(Page::Home),
        Route::Library(_) => decode(&bytes, user, language).map(Page::Library),
        _ => Some(Page::Profile(spotirust_core::actions::UserProfile {
            avatar: decode(&bytes, user, language)?,
            ..Default::default()
        })),
    }
}

pub fn store(user: &str, language: usize, page: &Page, epoch: u64) {
    let (file, data) = match page {
        Page::Home(h) => (path("home"), serde_json::to_vec(&(user, language, h))),
        Page::Library(l) => (path("library"), serde_json::to_vec(&(user, language, l))),
        Page::Profile(p) => (
            path("avatar"),
            serde_json::to_vec(&(user, language, &p.avatar)),
        ),
        _ => return,
    };
    let Ok(data) = data else { return };
    // A queued refresh must not restore a preview after logout or Clear cache.
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if epoch != generation() || user.is_empty() {
        return;
    }
    if data.len() as u64 > LIMIT {
        let _ = fs::remove_file(file);
        return;
    }
    let Some(parent) = file.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = file.with_extension(format!("tmp-{}", std::process::id()));
    if fs::write(&tmp, data)
        .and_then(|_| fs::rename(&tmp, file))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spotirust_core::catalog::HomeData;

    #[test]
    fn preview_is_scoped_and_corrupt_data_is_a_miss() {
        let data = serde_json::to_vec(&("alex", 1, HomeData::default())).unwrap();
        assert!(decode::<HomeData>(&data, "alex", 1).is_some());
        assert!(decode::<HomeData>(&data, "alex", 2).is_none());
        assert!(decode::<HomeData>(&data, "other", 1).is_none());
        assert!(decode::<HomeData>(&data[..8], "alex", 1).is_none());
    }
}
