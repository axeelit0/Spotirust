# Spotirust 0.3.1

## What’s new

- Spotirust can now check for updates even when GitHub’s API rate limit is reached.

# Spotirust 0.3.0

## What’s new

- AutoMix now favors beat sync, keeps pitch steady and blends melodies longer when tempos differ.
- Home and Your Library show saved previews while they refresh. Cached tracks use less memory during playback.
- Glass effects and cover art take less work to draw. Menus open from their buttons and respect your transparency settings.
- Sorted playlists keep their order as you scroll. Windows playback recovers more reliably after output changes and Bluetooth interruptions.

# Spotirust 0.2.34

<!-- internal -->

## What’s new

- AutoMix echo transitions bring in the next melody earlier, keep the previous track audible longer and repeat the echo on the incoming beat.

# Spotirust 0.2.33

<!-- internal -->

## What’s new

- AutoMix prioritizes beat sync, including shorter phrases and half or double time. Echo is reserved for tracks without a reliable shared rhythm.

# Spotirust 0.2.32

<!-- internal -->

## What’s new

- AutoMix echo transitions overlap melodies for longer and soften competing drum hits. Matching also considers half and double time.

# Spotirust 0.2.31

<!-- internal -->

## What’s new

- AutoMix echo transitions briefly match steady beats, then ease back to the original tempo while preserving pitch. The outgoing drums fade before the next beat.

# Spotirust 0.2.30

<!-- internal -->

## What’s new

- AutoMix uses changes in energy and available key information to choose transitions. It handles free-time intros, stereo pitch, loop joins, peaks and replaced local files more accurately.

# Spotirust 0.2.29

<!-- internal -->

## What’s new

- AutoMix reuses recent beat analyses, limits background work when skipping songs and keeps available bass levels for smoother transitions.

# Spotirust 0.2.28

<!-- internal -->

## What’s new

- AutoMix looks for beats from 60 to 200 BPM, favors steadier transitions and preserves stereo balance during peaks. Live edits keep tempo changes in sync.

# Spotirust 0.2.27

<!-- internal -->

## What’s new

- AutoMix now detects beats in both stereo channels, recognizes accented three-beat bars and avoids extending the beat grid beyond the analyzed audio.

# Spotirust 0.2.26

<!-- internal -->

## What’s new

- Menus and submenus open and close a little faster.

# Spotirust 0.2.25

<!-- internal -->

## What’s new

- Menus now glide back into their buttons when closed. Submenus unfold from the side of the row where they appear.

# Spotirust 0.2.24

<!-- internal -->

## What’s new

- Menus expand from the button you press. The player keeps its frosted background, and changing transparency leaves settings rows and theme previews intact.

# Spotirust 0.2.23

<!-- internal -->

## What’s new

- Selection bubbles now fit their labels. The transparency slider also adjusts the glass behind the sidebar, player, search field and drop-downs.

# Spotirust 0.2.22

<!-- internal -->

## What’s new

- Sorted playlists now keep their order while you scroll. Even long lists respond faster, and editing a playlist or changing the sort order refreshes the view.

# Spotirust 0.2.21

<!-- internal -->

## What’s new

- When glass panels overlap, SpotiRust avoids blurring the same background twice. This saves GPU time when scrolling through playlists.

# Spotirust 0.2.20

<!-- internal -->

## What’s new

- Scrolling through Home and playlists takes less GPU time. SpotiRust now skips redundant clipping calculations without changing how covers, text or fades look.

# Spotirust 0.2.19

<!-- internal -->

## What’s new

- The player uploads a cover’s blurred background only when it is needed, reducing graphics memory use in large playlists.

# Spotirust 0.2.18

<!-- internal -->

## What’s new

- Scrolling through covers on Home takes less GPU time while preserving the same image detail.

# Spotirust 0.2.17

<!-- internal -->

## What’s new

- The sidebar and player now use a lighter rendering path for frosted glass, keeping the same reflections and sharp edges.

# Spotirust 0.2.16

<!-- internal -->

## What’s new

- When the screen is still, SpotiRust skips duplicate frames. Blurred panels can also use smaller graphics buffers without lowering the resolution.

# Spotirust 0.2.15

<!-- internal -->

## What’s new

- Selected tabs and options now let the background show through, with soft highlights as you slide between them.
- Scrolling avoids redundant glass effects and reuses less memory for large playlists.
- Moving reflections and scrolling now reuse unchanged parts of the scene and the glass backdrop.
- Scrolling now reuses a full-resolution layer for the cover background and its tint while they stay unchanged.
- Closing to the tray works again after reopening from a shortcut. Audio playback can recover when Windows switches outputs or a Bluetooth device stops responding.

# Spotirust 0.2.14

<!-- internal -->

## What’s new

- Home and Your Library now show recently saved content while Spotify refreshes. Smaller cover images use less memory as you browse.
- Playing cached tracks usually takes less RAM because SpotiRust reads them a few blocks at a time.

# Spotirust 0.2.13

<!-- internal -->

## What’s new

- The window opens while Windows prepares graphics. SpotiRust also redraws less often when idle and keeps fewer unused covers in memory.

# Spotirust 0.2.12

## What’s new

- The improvements from the 0.2.11 hotfix are now available through automatic updates.

# Spotirust 0.2.11-hotfix

## What’s new

- Windows now links the player to its Start menu shortcut so it can identify SpotiRust in the media controls.
- Lyrics now favor sources that agree on timing, even when a less accurate source has more word timestamps.
- The window opens while graphics load. A short tour introduces themes, lyrics and AutoMix on first launch.

# Spotirust 0.2.11

## What’s new

- You can now go back to a previous version on Windows. We back up your settings first and pause automatic updates.
- Lyrics now account for audio buffering and compare timestamps across sources to catch songs that are out of sync. Manual offsets take priority.
- Windows media controls now show SpotiRust and the current cover art. Settings tabs are more compact and the background blurs behind these notes.

# Spotirust 0.2.10

## What’s new

- After an update, release notes now wait for Home to load so you can see your music behind them.

# Spotirust 0.2.9

## What’s new

- The playback tabs now sit in the center of the settings panel, even when you resize the window.
- You can now see your music and cover art more clearly behind release notes and update prompts.

# Spotirust 0.2.8

## What’s new

- Playback tabs now take up less space. The glass highlight follows the width of each label.
- On Windows, Spotirust can now download updates from GitHub automatically. You decide when to restart. You can turn this off in Settings → About.

# Spotirust 0.2.7

## What’s new

- Spotirust now speaks French and Italian. Choose your language in General.
- Playback now brings together audio, lyrics, the equalizer and AutoMix (beta).
- Long labels no longer overlap shortcuts in the player menu. The menu fits the text and the keys still work.

# Spotirust 0.2.6

## What’s new

- Automatic lyrics can now fill in censored words from matching lines in other sources while keeping the best timing.
- Lyrics now follow the timing correction in LRC files. You can also fine-tune one song without affecting the others.

# Spotirust 0.2.5

## What’s new

- AutoMix now listens for the bass to come in when tempos are far apart. With Spleeter, it softens competing drum hits while the melodies overlap.
- The search bar now stays centered in the window when you expand or collapse the library.

# Spotirust 0.2.4

## What’s new

- AutoMix now blends the instrumental ending with the next intro. With Spleeter ready, you hear the ending instead of the same few seconds on repeat.
- When tempos differ widely, AutoMix keeps the overlap shorter so the two rhythms clash less.
- The heart springs back when you release it. Use the arrow on the right of the library to collapse it.

# Spotirust 0.2.3

## What’s new

- AutoMix now brings the next track in gradually. The vocals fade over several beats and the bass changes hands more smoothly, even in echo transitions.
- When the beats match and the instrumental is ready, both songs start moving toward the new tempo earlier in the mix.

# Spotirust 0.2.2

## What’s new

- You can now reach every Settings tab from one row. Keyboard shortcuts have moved to General.
- With Librosa installed, AutoMix checks the beat and bass at the end of one song and the start of the next to time the transition.
- AutoMix now lets longer instrumental phrases play before repeating them and fades vocals out more gradually.

# Spotirust 0.2.1

## What’s new

- You can now switch between music, podcasts and audiobooks right beside the greeting, just above your playlists.
- Discord was showing Rustify while you listened. SpotiRust now sends its own name with each song.
- Some transitions still sound abrupt, so we’ve marked AutoMix as beta while we work on smoother mixes.
- We’ve removed the setup button from Settings until SpotiRust has its own installer.

# Spotirust 0.2.0

## What’s new

- Optional AI vocal separation for AutoMix on Windows
- Install Spleeter in AutoMix settings to loop the instrumental backing in playback and previews

# Spotirust 0.1.10

## What’s new

- AutoMix now uses longer beat loops and gradual tempo changes
- Preview the next mix in Settings without losing your place in the song

# Spotirust 0.1.9

## What’s new

- AutoMix now swaps bass on the beat and uses a timed echo to bridge different tempos

# Spotirust 0.1.8

## What’s new

- A larger greeting on Home
- AutoMix blends songs in your queue or playlist and syncs beats when they match
- Crossfade has moved to AutoMix in Settings

# Spotirust 0.1.7

## What’s new

- Home greetings change with the time and the music in your shortcuts
- Playback retries automatically when an audio device reconnects
- DJ availability is checked using your account country when available
- Inter is now the interface font on Windows and Linux

# Spotirust 0.1.6

## What’s new

- On Windows, the volume slider follows the curve of your audio output
- Finer control at low volumes with the same maximum level

# Spotirust 0.1.5

## What’s new

- Eight Home shortcuts in two rows of four on wide screens
- Smaller rounded covers and circular outlines around the scroll arrows
- Play buttons appear when you hover over a card

# Spotirust 0.1.4

## What’s new

- The window stays opaque at every setting
- Adjust how much of the blurred cover shows through in Appearance
- More of the cover colors show through the glass player

# Spotirust 0.1.3

## What’s new

- Search, filters and profile together at the top of Home
- Open Devices from the player and fold the library with the app icon
- Adjust background and control transparency separately
- A roomier Home, softer player corners and a new look for release notes

# Spotirust 0.1.2

## What’s new

- Choose a lyrics provider or keep automatic selection
- See when lyrics are missing or a search failed
- Scroll through previous releases in Settings → About

# Spotirust 0.1.1

## What’s new

- Better Lyrics and optional Spicy Lyrics with your own server key
- Automatic selection of the best matching synced lyrics
- More natural word timing when only line timestamps are available

# Spotirust 0.1.0

## What’s new

- Play Spotify and your local music files
- Shape your sound with the equalizer and effects
- Follow synced lyrics, even in the mini player
- Control other devices with Spotify Connect

<!-- End of Spotirust release history -->

# Spotirust 0.1.8

## What’s new

- Localized interface in English, Русский, Polski, Deutsch and Español with a language picker, Custom CSS and theme settings, playlist sorting (title, artist, album, added date, duration and custom order), a localized date-added column in Liked Songs, explicit-content E badges, refined track rows and a drag-reorderable compact queue.
- Playback and search upgrades: official track relinking for explicit and clean editions while keeping the requested track in the UI, fresher auth-token handling with refresh/retry fixes, streaming-quality selection with lossless fallback, pinned search filters with infinite scroll, deduplicated search history, restored player state and complete loading of long albums.
- Platform and reliability fixes: the macOS tray build is repaired, Wayland now closes and quits cleanly, Linux returns large temporary decode buffers to the system, Windows gets its taskbar icon and GPU choice fixed, update restarts quit the old copy reliably, and equalizer controls, installer labels and remaining untranslated strings are cleaned up.

## Updating from 0.1.7

Choose **Update Now** when prompted or open **Settings → Check for updates**.

## Downloads

| Platform | Files |
| --- | --- |
| Windows x64 | `Spotirust-0.1.8-windows-x86_64-Setup.exe` (installer) or `Spotirust-0.1.8-windows-x86_64.exe` (portable) |
| macOS 12+ (Apple Silicon and Intel) | `Spotirust-0.1.8-macos-universal.dmg` or `.zip` |
| Linux x86_64 (glibc 2.39+) | `.deb`, `.rpm`, Arch `.pkg.tar.zst`, AppImage, `.tar.gz`, or the standalone binary |
| NixOS / Nix | `nix run github:Davidonchik/rustify` or `nix profile install github:Davidonchik/rustify` |

The macOS app is ad-hoc signed. See the [macOS guide](https://github.com/Davidonchik/rustify/blob/v0.1.8/MACOS.md#running-on-a-mac) for first-launch instructions.

[Full changelog](https://github.com/Davidonchik/rustify/compare/v0.1.7...v0.1.8) · [License and third-party resources](https://github.com/Davidonchik/rustify/tree/v0.1.8#license-and-third-party-resources)
