//! Optional local Spleeter model. The only network requests are the two
//! pinned weight downloads, initiated by the Install button.
use super::*;
use ring::digest::{Context as Digest, SHA256};
use spotirust_player::Separator;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub const WORKER: &str = "--spotirust-separate";
const BASE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-spleeter-2stems/resolve/7001ba316a615cacddb3f9ef3ec416661a277e26";
const FILES: [(&str, u64, &str); 2] = [
    (
        "vocals.onnx",
        39_318_336,
        "bdc16ab6bf6117ddd4842c19e80e40e2be188fc555295064d424616b0224ac97",
    ),
    (
        "accompaniment.onnx",
        39_318_343,
        "671ace17acd3720674a2bc14de32ac6292453dec20d9eb0ba4255d4ad8e3d8c0",
    ),
];

fn model_dir() -> PathBuf {
    spotirust_core::user_data::data_dir().join("models/spleeter-2stems-v1")
}

fn installed(dir: &Path) -> bool {
    FILES.iter().all(|(name, size, _)| {
        dir.join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == *size)
    })
}

#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    cancel: AtomicBool,
}

fn checked_copy(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    expected: &str,
    progress: &Progress,
) -> Result<(), ()> {
    let mut sha = Digest::new(&SHA256);
    let mut total = 0;
    let mut buf = vec![0; 65536];
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        let n = input.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(());
        }
        sha.update(&buf[..n]);
        output.write_all(&buf[..n]).map_err(|_| ())?;
        progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
    let hex: String = sha
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if total != size || hex != expected {
        return Err(());
    }
    Ok(())
}

fn install(dir: &Path, progress: &Progress) -> Result<(), ()> {
    let client = reqwest::blocking::ClientBuilder::from(spotirust_core::proxy::client_builder())
        .https_only(true)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(240))
        .user_agent(concat!("SpotiRust/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| ())?;
    std::fs::create_dir_all(dir).map_err(|_| ())?;
    let staging = dir.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&staging).map_err(|_| ())?;
    let result = (|| {
        for (name, size, hash) in FILES {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(());
            }
            let response = client
                .get(format!("{BASE}/{name}?download=true"))
                .send()
                .and_then(|r| r.error_for_status())
                .map_err(|_| ())?;
            let file = std::fs::File::create_new(staging.join(name)).map_err(|_| ())?;
            checked_copy(response, file, size, hash, progress)?;
        }
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        for (name, _, _) in FILES {
            std::fs::rename(staging.join(name), dir.join(name)).map_err(|_| ())?;
        }
        Ok(())
    })();
    for (name, _, _) in FILES {
        let _ = std::fs::remove_file(staging.join(name));
    }
    let _ = std::fs::remove_dir(staging);
    result
}

/// This branch runs before desktop initialization, in a fresh process. WinML
/// may not survive being unloaded and initialized again on some Windows builds.
/// Only bounded PCM crosses the two anonymous pipes. No song IDs or tokens.
pub fn serve() -> Result<(), ()> {
    let dir = model_dir();
    for (name, size, hash) in FILES {
        let file = std::fs::File::open(dir.join(name)).map_err(|_| ())?;
        checked_copy(file, std::io::sink(), size, hash, &Progress::default())?;
    }
    let net = Separator::load(&dir).map_err(|_| ())?;
    let pcm = net.infer(std::io::stdin().lock()).map_err(|_| ())?;
    let mut out = std::io::BufWriter::with_capacity(65536, std::io::stdout().lock());
    for x in pcm.iter() {
        out.write_all(&x.to_le_bytes()).map_err(|_| ())?;
    }
    out.flush().map_err(|_| ())
}

fn run_worker(exe: &Path, packet: Vec<u8>, cancel: &AtomicBool) -> Result<Arc<[f32]>, ()> {
    let n = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    let mut child = Command::new(exe)
        .arg(WORKER)
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ())?;
    let mut input = child.stdin.take().ok_or(())?;
    let output = child.stdout.take().ok_or(())?;
    let io = std::thread::spawn(move || {
        input.write_all(&packet).ok()?;
        drop(input);
        let mut bytes = Vec::with_capacity(n * 8);
        output
            .take((n * 8 + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() == n * 8).then_some(bytes)
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(()),
            Ok(None)
                if !cancel.load(Ordering::Relaxed)
                    && started.elapsed() < Duration::from_secs(90) =>
            {
                std::thread::sleep(Duration::from_millis(40));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    }
    let bytes = io.join().map_err(|_| ())?.ok_or(())?;
    let samples: Vec<_> = bytes
        .chunks_exact(4)
        .map(|p| f32::from_le_bytes(p.try_into().unwrap()))
        .collect();
    if samples.iter().any(|v| !v.is_finite()) {
        return Err(());
    }
    Ok(samples.into())
}

struct Render {
    songs: [String; 2],
    blend: spotirust_player::Blend,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<spotirust_player::TransitionStems, ()>>,
    status: Status,
}
impl Drop for Render {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Idle,
    Preparing,
    Ready,
    Fallback,
}

pub struct Controller {
    pub installed: bool,
    pub install_failed: bool,
    progress: Arc<Progress>,
    download: Option<mpsc::Receiver<Result<(), ()>>>,
    render: Option<Render>,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            installed: installed(&model_dir()),
            install_failed: false,
            progress: Arc::default(),
            download: None,
            render: None,
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Controller {
    pub fn status(&self) -> Status {
        self.render.as_ref().map_or(Status::Idle, |r| r.status)
    }
    pub fn start(&mut self) {
        if self.download.is_some() {
            return;
        }
        self.install_failed = false;
        self.progress = Arc::default();
        let progress = self.progress.clone();
        let (tx, rx) = mpsc::channel();
        self.download = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(install(&model_dir(), &progress));
            crate::tray::wake();
        });
    }
    pub fn percent(&self) -> Option<u64> {
        self.download
            .as_ref()
            .map(|_| self.progress.bytes.load(Ordering::Relaxed) * 100 / (FILES[0].1 + FILES[1].1))
    }
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }

    pub fn poll_install(&mut self) -> bool {
        let Some(rx) = &self.download else {
            return false;
        };
        let success = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return false,
            Ok(Ok(())) => true,
            _ => false,
        };
        self.download = None;
        self.installed = installed(&model_dir());
        let cancelled = self.progress.cancel.load(Ordering::Relaxed);
        self.install_failed = !cancelled && !success;
        success && self.installed && !cancelled
    }

    pub fn remove(&mut self) {
        self.render = None;
        self.install_failed = false;
        for (file, _, _) in FILES {
            if let Err(e) = std::fs::remove_file(model_dir().join(file)) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    self.install_failed = true;
                }
            }
        }
        self.installed = installed(&model_dir());
    }

    pub fn sync(&mut self, player: &Player, plan: Option<(&[String; 2], spotirust_player::Blend)>) {
        let same = self.render.as_ref().is_some_and(|job| {
            plan.is_some_and(|(songs, blend)| songs == &job.songs && blend == job.blend)
        });
        if !same {
            if self.render.take().is_some() {
                player.send(PlayerCommand::SetInstrumental(None));
            }
            let Some((songs, blend)) = plan.filter(|_| self.installed) else {
                return;
            };
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            self.render = Some(Render {
                songs: songs.clone(),
                blend,
                cancel: cancel.clone(),
                rx,
                status: Status::Preparing,
            });
            let pair = songs.clone();
            std::thread::spawn(move || {
                let _ = tx.send(prepare(&pair, blend, &cancel));
                crate::tray::wake();
            });
            return;
        }
        let Some(job) = self
            .render
            .as_mut()
            .filter(|j| j.status == Status::Preparing)
        else {
            return;
        };
        match job.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => (),
            Ok(Ok(samples)) => {
                job.status = Status::Ready;
                player.send(PlayerCommand::SetInstrumental(Some(
                    spotirust_player::Instrumental {
                        songs: job.songs.clone(),
                        blend: job.blend,
                        samples,
                    },
                )));
            }
            _ => job.status = Status::Fallback,
        }
    }
}

fn prepare(
    songs: &[String; 2],
    blend: spotirust_player::Blend,
    cancel: &AtomicBool,
) -> Result<spotirust_player::TransitionStems, ()> {
    let started = Instant::now();
    let decoder = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        if let Some(input) = spotirust_player::separation_input(&songs[0]) {
            break input;
        }
        // The current download may not yet be committed to the local cache.
        if started.elapsed() > Duration::from_secs(18) {
            return Err(());
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    let packet = Separator::prepare_mix(decoder, blend, false).map_err(|_| ())?;
    if cancel.load(Ordering::Relaxed) {
        return Err(());
    }
    #[cfg(not(test))]
    let exe = std::env::current_exe().map_err(|_| ())?;
    #[cfg(test)]
    let exe = PathBuf::from(std::env::var_os("SPOTIRUST_TEST_EXE").ok_or(())?);
    let outro = run_worker(&exe, packet, cancel)?;
    // Keep the full ending even if the second song is still being cached.
    let intro = spotirust_player::separation_input(&songs[1]).and_then(|decoder| {
        if cancel.load(Ordering::Relaxed) { return None; }
        let packet = Separator::prepare_mix(decoder, blend, true).ok()?;
        if cancel.load(Ordering::Relaxed) { return None; }
        run_worker(&exe, packet, cancel).ok()
    });
    if cancel.load(Ordering::Relaxed) { return Err(()); }
    Ok(spotirust_player::TransitionStems::prepare(blend, outro, intro))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_size_hash_and_cancel_before_activation() {
        let progress = Progress::default();
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let valid = |input: &[u8]| checked_copy(input, std::io::sink(), 3, hash, &progress).is_ok();
        assert!(valid(b"abc"));
        assert!(!valid(b"abd"));
        assert!(!valid(b"ab"));
        assert!(!valid(b"abcd"));
        progress.cancel.store(true, Ordering::Relaxed);
        assert!(!valid(b"abc"));
    }

    #[test]
    #[ignore = "downloads the two pinned ONNX models to a test directory"]
    fn install_in_fixture() {
        let dir = PathBuf::from(std::env::var_os("SPOTIRUST_TEST_INSTALL").unwrap());
        let progress = Progress::default();
        install(&dir, &progress).unwrap();
        assert!(installed(&dir));
        assert_eq!(progress.bytes.load(Ordering::Relaxed), FILES[0].1 + FILES[1].1);
    }
}
