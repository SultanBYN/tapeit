# Phase 1 QA Matrix

Manual release QA. Run it on installers from the **draft release** built by `.github/workflows/release.yml` (not dev builds, except where a case says otherwise) before publishing `v0.1.0`.

**Legend:** ✅ pass · ❌ fail + issue link (e.g. `❌ #42`) · ⏭ not applicable / not available · blank = not run

**Release under test:** `v0.1.0` draft · **Commit:** `________` · **Date:** `________` · **Tester:** `________`

## Environments

| Column | OS | Hardware | Session / notes |
|--------|----|----------|-----------------|
| **Win** | Windows 10 or 11 (note which) | x86_64 | |
| **Mac13+** | macOS 13+ | Apple Silicon | `aarch64` dmg |
| **Mac12** | macOS 12.3–12.x | Intel (if available) | `x64` dmg; system audio must be disabled |
| **U-Way** | Ubuntu 22.04 Wayland | x86_64 | see note below |
| **X11** | Ubuntu X11 session or Fedora | x86_64 | note distro + session |

> **Ubuntu 22.04:** release packages are built on Ubuntu 24.04 (22.04 can't build libspa 0.8), so the prebuilt `.deb` needs glibc 2.39 and won't install on 22.04. Test the AppImage there, and record any failure as an issue; otherwise use 24.04 for the `.deb` row and note it.

## Cases

| # | Case | Steps | Pass criteria | Win | Mac13+ | Mac12 | U-Way | X11 |
|---|------|-------|---------------|-----|--------|-------|-------|-----|
| 1 | Display capture, no audio, 1 min | Both audio toggles off, record a display ~60 s by stopwatch | `ffprobe` duration within ±0.2 s of the stopwatch | | | | | |
| 2 | Window capture (odd size), resize mid-recording | Size a window to an odd size (e.g. 801×601), record it, resize during recording | No crash; file plays; size stays the initial size (padded to even) | | | | | |
| 3 | Static screen, 2 min | Record an unchanging display for 2 min | Duration correct (±0.2 s); no frozen/short file | | | | | |
| 4 | Mic only | Mic on, system off; speak, then clap on camera/screen | Correct pitch (not chipmunk/slow); clap A/V offset < 100 ms | | | | | |
| 5 | System audio only | System on, mic off; play a video with sound | System audio present; no mic in the track | | | ⏭ toggle disabled | | |
| 6 | Mic + system, 10 min | Both on; play audio, talk, clap at start and end | End-of-file sync < 100 ms; app memory roughly flat (Task Manager / Activity Monitor / `top`) | | | | | |
| 7 | Pause / resume ×3 | Record, pause/resume 3 times (mix overlay buttons and Ctrl+Shift+P) | Timer continues from where it paused; file length = active time (±0.3 s) | | | | | |
| 8 | Stop via overlay / main window / Ctrl+Shift+R | Three recordings, each stopped a different way | Each saves; overlay closes; main window restored; "Saved" banner shows | | | | | |
| 9 | Start via Ctrl+Shift+R | Main window idle (unfocused), press Ctrl+Shift+R | Recording starts with the current UI settings; overlay appears; main minimizes | | | | | |
| 10 | Screenshot idle + during recording | Ctrl+Shift+S and the camera button while idle; Ctrl+Shift+S while recording | PNG saved each time with the right content; recording unaffected | | | | | |
| 11 | FFmpeg missing → banner | Delete the bundled `ffmpeg[.exe]` next to the app executable (macOS: `Tapeit.app/Contents/MacOS/ffmpeg`) and make sure none is on PATH / `TAPEIT_FFMPEG`; launch | "FFmpeg not found" banner; Record disabled; screenshots still work; no crash | | | | | |
| 12 | Permission denied | macOS: deny Screen Recording, then (separately) Microphone. Linux: cancel the portal dialog | Clear error message in the main window; no hang; UI recovers to idle | ⏭ | | | | |
| 13 | Encoder failure | Start recording, then kill the `ffmpeg` child process (Task Manager / `pkill ffmpeg`) | `recording-failed` message shown; overlay closes; main restored; can record again | | | | | |
| 14 | Clean-machine install | Fresh VM / user with no FFmpeg or dev tools; install from the draft release | Installs, launches, records with audio. Windows: **no console window flashes** on start/stop. macOS (launched from Finder): mic prompt appears | | | | | |

## Results log

| # | Env | Result | Issue | Notes |
|---|-----|--------|-------|-------|
| | | | | |

## Measuring

- Duration: `ffprobe -v error -show_entries format=duration -of csv=p=0 tapeit_*.mp4`
- Stream durations: `ffprobe -v error -show_entries stream=codec_type,duration -of compact tapeit_*.mp4`
- A/V sync: open the file in a video editor (or step through with `ffplay`) and compare the clap frame with the audio transient.
- Logs: run with `RUST_LOG=tapeit=debug` (dev) to see the resolved FFmpeg path, pacer and mux offsets.

## Sign-off

Minimum to publish `v0.1.0`: all cases ✅ (or ⏭ with a reason) on **Win**, **Mac13+**, and one Ubuntu column. Then publish the draft release in GitHub.
