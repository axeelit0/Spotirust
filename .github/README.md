<div align="center">

<img src="https://raw.githubusercontent.com/axeelit0/Spotirust/main/assets/spotirust_logo.png" alt="" width="84">

# Spotirust

**A Rust desktop player for Spotify and your local music.**

[Download for Windows x64](https://github.com/axeelit0/Spotirust/releases/latest) · [Release history](https://github.com/axeelit0/Spotirust/blob/main/RELEASE_NOTES.md) · [Report an issue](https://github.com/axeelit0/Spotirust/issues)

</div>

![Spotirust Home with a compact library, a warm background drawn from the current cover and the floating player](https://raw.githubusercontent.com/axeelit0/Spotirust/main/.github/images/home.png)

Spotirust puts your library, search and playback controls in one window. The glass theme picks up colors from the current cover. Collapse the sidebar to make room for more albums, or switch to the mini player when you want to keep listening while you work.

## Get started

1. Open the [latest Windows release](https://github.com/axeelit0/Spotirust/releases/latest). Choose the file ending in **-Setup.exe** to install for your Windows account, or **-x86_64.exe** to run the portable version.
2. Launch Spotirust, choose a theme and sign in to Spotify. Some playback features depend on your account, region and available devices.
3. Pick a track or add a folder of local music. Open **Settings → Playback** to adjust audio, lyrics, the equalizer and AutoMix.

The Windows builds are unsigned. Each release includes `SHA256SUMS.txt` so you can compare the downloaded file with its published checksum using PowerShell’s `Get-FileHash`.

## Listen your way

| Feature | What you can do |
| --- | --- |
| Library and search | Find music, podcasts and audiobooks. Browse recent plays, pin favorites, and organize playlists into folders. |
| Playback | Reorder the queue, set a sleep timer, repeat a section with A–B markers, and switch audio outputs. |
| Lyrics | Follow the words as they light up, choose a lyrics source or let Spotirust rank the available results. Adjust the timing of a single song without affecting the rest of your library. |
| Local files | Play music from your computer and load matching lyrics from LRC, TTML, QRC or plain text files. |
| Devices | Control playback on compatible Spotify Connect devices. Use the mini player, full-screen view, keyboard shortcuts or media keys. |
| Appearance | Choose between glass and classic themes, adjust the visibility of the blurred cover, change the transparency of controls, or reduce motion. |
| Sharing | Optionally show what you are listening to through Discord Rich Presence. |

![A playlist and its playback queue side by side](https://raw.githubusercontent.com/axeelit0/Spotirust/main/.github/images/queue.png)

## Shape the sound

Use the **6-band or 12-band equalizer** to adjust the bass, mids and treble. Start with a preset, save your own, or watch the spectrum as the track plays.

![Equalizer controls in Playback settings](https://raw.githubusercontent.com/axeelit0/Spotirust/main/.github/images/equalizer.png)

**AutoMix** looks for a steady beat shared by both tracks. It can temporarily adjust tempo while preserving pitch. When the rhythms cannot lock, it overlaps the melodies and times a short echo to the incoming beat. With no reliable pulse it uses a smooth fade. Preview the transition in **Settings → Playback**. Optional local analysis with Librosa and vocal separation with Spleeter can help with difficult transitions. For a fixed crossfade, turn off AutoMix.

## Languages and lyrics

The interface is available in English, Spanish, French, Italian, German, Polish, Russian and Indonesian. Change it in **Settings → General**.

Lyrics can come from Spotify, Better Lyrics, LRCLIB and other supported sources. Spicy Lyrics requires your own approved server key. Word-level timing is estimated when a provider only supplies timestamps for whole lines.

## Updates

Starting with 0.2.8, Windows x64 builds check GitHub for a stable release at startup and every six hours. Spotirust checks the file size and SHA-256 before asking you to restart. You can postpone the restart, disable automatic downloads, or check manually in **Settings → About**. Versions older than 0.2.8 need a one-time manual upgrade.

## Build from source

On Windows x64, install stable Rust with the MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++**. Run these commands in PowerShell from the repository root.

```powershell
cargo build --locked --release -p spotirust
./scripts/package-windows.ps1
```

The installer, portable executable and checksums are written to `dist/windows`. The app can also run directly from `target/release/Spotirust.exe`.

## Credits and licenses

Spotirust is an independent project based on [Rustify](https://github.com/Davidonchik/rustify). It is not affiliated with Spotify AB.

- [MIT license and original contributor notice](https://github.com/axeelit0/Spotirust/blob/main/LICENSE)
- [Inter font license](https://github.com/axeelit0/Spotirust/blob/main/crates/spotirust/assets/fonts/OFL.txt) and [vendored components](https://github.com/axeelit0/Spotirust/tree/main/vendor)
- [SpotiRip-Lossless resources and attribution](https://github.com/axeelit0/Spotirust/blob/main/crates/spotirust-core/src/playplay/data/NOTICE.md), licensed under CC BY-NC-SA 4.0

Screenshots use a demo library. Music availability and artwork vary by account.
