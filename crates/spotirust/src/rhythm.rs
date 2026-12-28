//! Offline edge analysis. No track identifiers, audio files or credentials go to Python.
use spotirust_core::mix::Grid;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, sync::Semaphore};

static SLOT: Semaphore = Semaphore::const_new(1);

fn root() -> PathBuf {
    spotirust_core::user_data::data_dir().join("models/librosa-0.11")
}

pub fn installed() -> bool {
    root().join("ready").is_file() && root().join("env/Scripts/python.exe").is_file()
}

pub async fn analyze(uri: &str, duration: u64, intro: bool) -> Option<Grid> {
    if !(6000..=3_600_000).contains(&duration) {
        return None;
    }
    let _slot = SLOT.acquire().await.ok()?;
    let start = if intro {
        0
    } else {
        duration.saturating_sub(40_000)
    };
    let id = uri.to_owned();
    let (_slot, rate, input) = tokio::task::spawn_blocking(move || {
        let mut audio = spotirust_player::separation_input(&id)?;
        Some((_slot, audio.sample_rate(), audio.rhythm_pcm(start)?))
    })
    .await
    .ok()??;
    run(
        root().join("env/Scripts/python.exe"),
        rate,
        input,
        start,
        duration,
    )
    .await
}

async fn run(
    python: PathBuf,
    rate: u32,
    input: Vec<u8>,
    start: u64,
    duration: u64,
) -> Option<Grid> {
    let output = tokio::time::timeout(Duration::from_secs(40), async {
        let mut child = Command::new(python)
            .creation_flags(0x08000000)
            .args(["-I", "-c", include_str!("rhythm.py")])
            .arg(rate.to_string())
            .env("OPENBLAS_NUM_THREADS", "1")
            .env("OMP_NUM_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(&input).await.ok()?;
        child.wait_with_output().await.ok()
    })
    .await
    .ok()??;
    if !output.status.success() {
        return None;
    }
    let (mut beats, levels): (Vec<(u32, bool)>, Vec<[u8; 2]>) =
        serde_json::from_slice(&output.stdout).ok()?;
    for (time, _) in &mut beats {
        *time = time.checked_add(start as u32)?;
    }
    beats.retain(|b| u64::from(b.0) <= duration);
    if beats.len() < 9 || !beats.windows(2).all(|p| p[0].0 < p[1].0) {
        return None;
    }
    // Unknown bins outside the measured edge are neutral, never silence.
    let mut wave = vec![[128; 3]; duration.div_ceil(100) as usize];
    for (bin, [bass, power]) in wave.iter_mut().skip((start / 100) as usize).zip(levels) {
        *bin = [bass, power, 0];
    }
    Some(Grid { beats, wave })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires the local Librosa environment"]
    async fn librosa_edges_align() {
        let python = PathBuf::from(std::env::var_os("SPOTIRUST_TEST_PYTHON").unwrap());
        let rate = 22050;
        let mut grids = Vec::new();
        for (start, step) in [(40000, 11025), (0, 10500)] {
            let input = (0..rate * 40)
                .flat_map(|i| {
                    let t = (i % step) as f32 / rate as f32;
                    let gain = if i / step % 4 == 0 { 1. } else { 0.25 };
                    ((440. * t).sin() * (-45. * t).exp() * gain).to_le_bytes()
                })
                .collect();
            let grid = run(python.clone(), rate, input, start, 80000)
                .await
                .unwrap();
            assert!(grid.beats[0].0 as u64 >= start);
            assert!(
                grid.beats[4]
                    .0
                    .abs_diff(grid.beats[0].0 + step * 4000 / rate)
                    < 10
            );
            grids.push(grid);
        }
        use spotirust_core::mix::{automix, MixLength, Song};
        let songs = [&grids[0], &grids[1]].map(|grid| Song {
            duration_ms: 80000,
            grid: Some(grid),
            bpm: 0.,
        });
        let plan = automix(&songs[0], &songs[1], MixLength::Balanced).unwrap();
        assert_eq!(plan.bars, 8);
        assert!((plan.speed - 120. / 126.).abs() < 0.01);
    }
}
