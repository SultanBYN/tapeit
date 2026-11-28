# Phase 1 — Baseline & CI

**Context:** Tapeit is a Tauri 2 + Rust + SolidJS screen recorder (see `CLAUDE.md`). PR #1 (`98edb2b`) fixed the Stop hang: FFmpeg's stderr is now drained on its own thread (`src-tauri/src/encoder/video.rs:53`) and frames are read on a separate reader thread with a polled stop flag (`src-tauri/src/capture/recorder.rs:154-278`). Nobody has tested that fix by hand yet. This phase sets a clean, verified baseline and adds CI so later cross-platform work compiles on all three OSes. Master plan: `00-master-plan.md`.

## What to build

### 1. Hygiene
- `npm uninstall cargo`. `cargo@0.8.0` on npm is an unrelated package; Rust's Cargo comes from rustup. Commit the updated `package.json`/`package-lock.json`.
- Keep the README line `npx @tauri-apps/cli build` (`@tauri-apps/cli` is already a devDependency).
- `.gitignore` already ignores `rustup-init.exe`; commit it.

### 2. Manual verification of the Stop fix (Windows)
Run `cargo tauri dev` and record the outcome of each case in the PR description:
1. Display, audio off, 10 s, Stop from the overlay → file saved and `recording-saved` received.
2. Display, mic + system on, 30 s, Stop from the overlay.
3. Static screen (nothing moving) for 20 s, then Stop. This is the case where `get_next_frame` blocks.
4. Stop via Ctrl+Shift+R.
5. Pause 5 s → resume → stop.

Note each resulting file's duration against wall-clock time (`ffprobe -show_entries format=duration`). The durations are **expected** to be short on static screens; Phase 2 fixes that. Here we only confirm that Stop works.

### 3. CI — `.github/workflows/ci.yml`
Matrix: `windows-latest`, `macos-latest`, `ubuntu-24.04`. (Not 22.04: its PipeWire 0.3.48 headers are too old for `libspa 0.8`, which scap pulls in — `spa_video_info_raw` has no `flags` field and a signed `modifier` there.)

```yaml
jobs:
  check:
    strategy: { fail-fast: false, matrix: { os: [windows-latest, macos-latest, ubuntu-24.04] } }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with: { components: clippy }
      - uses: Swatinem/rust-cache@v2
        with: { workspaces: src-tauri }
      - if: runner.os == 'Linux'
        run: sudo apt-get update && sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libpipewire-0.3-dev libpulse-dev libasound2-dev libclang-dev libxdo-dev
      - uses: actions/setup-node@v4
        with: { node-version: 20, cache: npm }
      - run: npm ci && npm run build
      - run: cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
      - run: cargo test --manifest-path src-tauri/Cargo.toml
```
- Trigger on push to `dev`/`main` and on PRs.
- If clippy `-D warnings` fails on existing code, fix the warnings. Don't loosen the flag. Warnings from dead code in `VideoEncoder::encode_frames` can be silenced with `#[allow(dead_code)]` for now (Phase 3 deletes it).
- **Expected:** Linux and macOS may fail to compile today (e.g. `scap` Linux deps, the `windows` crate used outside cfg). Fix compile errors only; behavior changes come in later phases. Record what failed.

## Files to create
- `.github/workflows/ci.yml`

## Files to modify
- `package.json`, `package-lock.json` (remove `cargo`)
- Any Rust file that needs `#[cfg]` fixes to compile on macOS/Linux

## Existing code to reference
- `src-tauri/Cargo.toml`: platform-specific deps are already split by `[target.'cfg(...)']`.
- `src-tauri/src/capture/sources.rs`: uses only the cross-platform scap API.

## Design constraints
- Do not change runtime behavior in this phase.
- `src-tauri/build.rs` / `tauri-build` needs `../dist` to exist, which is why `npm run build` runs before cargo.

## Acceptance criteria
- [ ] `cargo` is gone from `package.json` dependencies
- [ ] Manual Stop tests 1–5 pass on Windows, with results written in the PR
- [ ] CI is green on all three OSes (check + clippy + test)
- [ ] No runtime behavior changes
