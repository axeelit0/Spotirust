use super::*;

// Reviewed x64 releases that read the same profile and respect manual_updates.
// Pin the exact binaries independently of GitHub's mutable release metadata.
pub(super) const PREVIOUS: &[(&str, u64, &str)] = &[
    (
        "0.2.11-hotfix",
        39746048,
        "240501f49a9ac4cee1abe457d2bec53a991ac8016e3996526b2ce841accc19fd",
    ),
    (
        "0.2.11",
        39675392,
        "9304aec962a5ebca8d0a85b979dd45d2b520474be955326b395843aefdb366ce",
    ),
    (
        "0.2.10",
        39557632,
        "7f242a73e2923103d3edf751099e65078b4faf964165bb97d6d5c993d703d636",
    ),
    (
        "0.2.9",
        39557120,
        "c7e1628b9283126b5d4c88fddbbb399b09d593c98c478cb06c18949ddce686df",
    ),
    (
        "0.2.8",
        39586816,
        "3ba13c012f67e4173b212b794dfaa0aa67fa23a5d113f5f7bfe204f0a178cac5",
    ),
];

impl Updater {
    pub fn previous_versions() -> impl Iterator<Item = &'static str> {
        PREVIOUS
            .iter()
            .map(|r| r.0)
            .filter(|v| version_newer(CURRENT_VERSION, v))
    }

    pub fn offer_previous(&mut self, version: &str, now: f64) {
        if self.checking() || self.offer.is_some() || self.transfer.is_some() || self.restarting {
            return;
        }
        let Some(&(_, size, digest)) = PREVIOUS.iter().find(|r| r.0 == version) else {
            return;
        };
        if !version_newer(CURRENT_VERSION, version) {
            return;
        }
        let asset = asset_name(version);
        self.offer = Some(UpdateRelease {
            url: format!("{DOWNLOAD_ROOT}/v{version}/{asset}"),
            version: version.into(),
            asset,
            size,
            sha256: digest.into(),
        });
        self.opened = now;
        self.closing_at = None;
        self.manual = true;
        self.ready = None;
        self.failed = None;
    }
}

fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", unique_suffix()));
    let mut file = fs::File::create_new(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)
}

pub(super) fn install(dir: &Path, swap: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let backup = dir
        .join("rollback")
        .join(format!("{CURRENT_VERSION}-{}", unique_suffix()));
    let path = dir.join("interface.json");
    let prepare = || -> std::io::Result<_> {
        fs::create_dir_all(&backup)?;
        let original = if path.try_exists()? {
            let bytes = fs::read(&path)?;
            save(&backup.join("interface.json"), &bytes)?;
            Some(bytes)
        } else {
            None
        };
        let prefs = dir.join("prefs.json");
        if prefs.try_exists()? {
            save(&backup.join("prefs.json"), &fs::read(prefs)?)?;
        }
        // Persist before spawning the old process, even on a slow shutdown.
        let mut settings: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(original.as_deref().unwrap_or(b"{}"))?;
        settings.insert("manual_updates".into(), true.into());
        save(&path, &serde_json::to_vec(&settings)?)?;
        Ok(original)
    };
    let original = prepare().map_err(|e| format!("backup: {e}"))?;
    if let Err(error) = swap() {
        match original {
            Some(bytes) => save(&path, &bytes),
            None => fs::remove_file(&path),
        }
        .map_err(|e| format!("{error}, restore preferences: {e}"))?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pinned_older_builds_can_be_offered() {
        let mut u = Updater::default();
        for bad in ["../0.2.9", CURRENT_VERSION, "0.2.7", "99.0.0"] {
            u.offer_previous(bad, 0.);
            assert!(u.offer.is_none());
        }
        for version in Updater::previous_versions() {
            u.offer_previous(version, 1.);
            let r = u.offer.take().unwrap();
            assert!(r.url.ends_with(&format!(
                "/v{version}/Spotirust-{version}-windows-x86_64.exe"
            )));
            assert!(
                r.size > 0
                    && r.sha256.len() == 64
                    && r.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            );
            assert!(u.transfer.is_none());
        }
    }

    #[test]
    fn rollback_preserves_settings_and_recovers_on_failure() {
        let dir = std::env::temp_dir().join(format!("spotirust-rollback-{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("interface.json");
        let before = br#"{"skin":"Glass","future":[1,2],"manual_updates":false}"#;
        fs::write(&path, before).unwrap();
        fs::write(dir.join("prefs.json"), b"{}").unwrap();
        assert!(install(&dir, || Err("locked".into())).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        install(&dir, || Ok(())).unwrap();
        for entry in fs::read_dir(dir.join("rollback")).unwrap() {
            let b = entry.unwrap().path();
            assert_eq!(fs::read(b.join("interface.json")).unwrap(), before);
            assert_eq!(fs::read(b.join("prefs.json")).unwrap(), b"{}");
        }
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(settings["manual_updates"], true);
        assert_eq!(settings["future"][1], 2);
        fs::write(&path, b"invalid").unwrap();
        assert!(install(&dir, || panic!("invalid profile must block replacement")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
