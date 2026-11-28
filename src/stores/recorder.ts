import { createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface CaptureSource {
  id: string;
  name: string;
  source_type: "Screen" | "Window";
}

export interface RecordingConfig {
  source_id: string;
  fps: number;
  output_dir: string;
  record_audio: boolean;
  record_microphone: boolean;
}

export type RecordingStatus = "idle" | "recording" | "paused" | "encoding";

/** Whether an audio source can be recorded; `reason` explains why not. */
export interface SupportInfo {
  supported: boolean;
  reason: string | null;
}

export interface AudioCapabilities {
  system: SupportInfo;
  microphone: SupportInfo;
}

// Optimistic until the backend answers, so the toggles don't flash disabled.
const ASSUME_SUPPORTED: SupportInfo = { supported: true, reason: null };

export interface RecorderState {
  status: RecordingStatus;
  sources: CaptureSource[];
  selectedSourceId: string | null;
  fps: number;
  recordAudio: boolean;
  recordMicrophone: boolean;
  outputDir: string;
  outputPath: string | null;
  /** Active (un-paused) recording time in whole seconds, from the backend. */
  duration: number;
  error: string | null;
  audioCapabilities: AudioCapabilities;
  /** Path of the most recent screenshot, shown briefly as a banner. */
  lastScreenshot: string | null;
  takingScreenshot: boolean;
  /** Set when FFmpeg can't be run; recording is disabled and a banner shows. */
  ffmpegError: string | null;
}

const DEFAULT_STATE: RecorderState = {
  status: "idle",
  sources: [],
  selectedSourceId: null,
  fps: 30,
  recordAudio: true,
  recordMicrophone: true,
  outputDir: "",
  outputPath: null,
  duration: 0,
  error: null,
  audioCapabilities: { system: ASSUME_SUPPORTED, microphone: ASSUME_SUPPORTED },
  lastScreenshot: null,
  takingScreenshot: false,
  ffmpegError: null,
};

/** Backend `RecordingState` as carried by the `recording-state` event. */
type BackendState = "Idle" | "Recording" | "Paused" | "Encoding";

const ELAPSED_POLL_MS = 250;
const SCREENSHOT_BANNER_MS = 4000;

// --- Singleton store (module-level signals) ---

const [state, setState] = createSignal<RecorderState>({ ...DEFAULT_STATE });
let elapsedPoll: ReturnType<typeof setInterval> | null = null;
let screenshotBannerTimer: ReturnType<typeof setTimeout> | null = null;

// --- Backend events are the single source of truth for `status` ---

listen<{ state: BackendState }>("recording-state", (event) => {
  const status = event.payload.state.toLowerCase() as RecordingStatus;
  setState((prev) => ({
    ...prev,
    status,
    // A new recording starts the timer at 0 and clears the last result.
    ...(status === "recording" && prev.status === "idle"
      ? { duration: 0, outputPath: null }
      : {}),
  }));
  syncElapsedPoll(status);
});

listen<string>("recording-saved", (event) => {
  setState((prev) => ({ ...prev, status: "idle", outputPath: event.payload }));
  syncElapsedPoll("idle");
});

listen<{ message: string }>("recording-failed", async (event) => {
  setState((prev) => ({
    ...prev,
    status: "idle",
    outputPath: null,
    error: event.payload.message,
  }));
  syncElapsedPoll("idle");
  // The main window cleans up: the overlay may already be gone.
  try {
    await invoke("hide_overlay");
    await invoke("restore_main");
  } catch (err) {
    console.error("Failed to restore windows after recording failure:", err);
  }
});

// Ctrl+Shift+R while idle: the backend needs the UI's config to start.
listen("shortcut-start-requested", () => {
  if (state().status === "idle") void startRecording();
});

listen("shortcut-screenshot-requested", () => {
  void takeScreenshot();
});

/** Poll `get_elapsed_ms` while recording/paused; stop otherwise. */
function syncElapsedPoll(status: RecordingStatus) {
  const active = status === "recording" || status === "paused";
  if (active && !elapsedPoll) {
    void pollElapsed();
    elapsedPoll = setInterval(pollElapsed, ELAPSED_POLL_MS);
  } else if (!active && elapsedPoll) {
    clearInterval(elapsedPoll);
    elapsedPoll = null;
  }
}

async function pollElapsed() {
  try {
    const ms = await invoke<number>("get_elapsed_ms");
    const duration = Math.floor(ms / 1000);
    if (duration !== state().duration) setState((prev) => ({ ...prev, duration }));
  } catch (err) {
    console.error("Failed to read elapsed time:", err);
  }
}

async function loadAudioCapabilities() {
  try {
    const caps = await invoke<AudioCapabilities>("get_audio_capabilities");
    setState((prev) => ({
      ...prev,
      audioCapabilities: caps,
      // Never send a request for a source the backend can't capture.
      recordAudio: caps.system.supported && prev.recordAudio,
      recordMicrophone: caps.microphone.supported && prev.recordMicrophone,
    }));
  } catch (err) {
    console.error("Failed to load audio capabilities:", err);
  }
}

/** Called once at startup. Recording needs FFmpeg; screenshots don't. */
async function checkFfmpeg() {
  try {
    const version = await invoke<string>("check_ffmpeg");
    console.info("FFmpeg:", version);
    setState((prev) => ({ ...prev, ffmpegError: null }));
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error("FFmpeg check failed:", message);
    setState((prev) => ({ ...prev, ffmpegError: message }));
  }
}

async function loadSources() {
  // Independent of the source list; don't let one failure block the other.
  void loadAudioCapabilities();
  try {
    const sources = await invoke<CaptureSource[]>("get_capture_sources");
    const outputDir = (await getDefaultOutputDir()) || "C:\\Users\\Public\\Videos\\Tapeit";
    setState((prev) => ({
      ...prev,
      sources,
      selectedSourceId: sources.length > 0 ? sources[0].id : null,
      outputDir,
      error: null,
    }));
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error("Failed to load capture sources:", message);
    setState((prev) => ({ ...prev, error: `Failed to load sources: ${message}` }));
  }
}

function setSelectedSource(id: string) {
  setState((prev) => ({ ...prev, selectedSourceId: id }));
}

function setFps(fps: number) {
  setState((prev) => ({ ...prev, fps }));
}

function setRecordAudio(value: boolean) {
  setState((prev) => ({
    ...prev,
    recordAudio: value && prev.audioCapabilities.system.supported,
  }));
}

function setRecordMicrophone(value: boolean) {
  setState((prev) => ({
    ...prev,
    recordMicrophone: value && prev.audioCapabilities.microphone.supported,
  }));
}

function setOutputDir(dir: string) {
  setState((prev) => ({ ...prev, outputDir: dir }));
}

async function startRecording() {
  const current = state();
  if (!current.selectedSourceId) {
    setState((prev) => ({ ...prev, error: "No source selected" }));
    return;
  }
  // The banner already explains it; also covers Ctrl+Shift+R.
  if (current.ffmpegError) return;

  try {
    setState((prev) => ({ ...prev, error: null }));

    const config: RecordingConfig = {
      source_id: current.selectedSourceId,
      fps: current.fps,
      output_dir: current.outputDir,
      record_audio: current.recordAudio,
      record_microphone: current.recordMicrophone,
    };

    // Status follows from the `recording-state` events; background
    // failures arrive as `recording-failed`.
    await invoke<string>("start_recording", { config });

    // Show overlay and minimize main window
    await invoke("show_overlay");
    await invoke("minimize_main");
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error("Failed to start recording:", message);
    setState((prev) => ({ ...prev, error: `Recording failed: ${message}` }));
  }
}

async function stopRecording() {
  try {
    // Status moves to "encoding" and then "idle" via backend events.
    await invoke("stop_recording");

    // Clean up overlay and restore main window
    await invoke("hide_overlay");
    await invoke("restore_main");
  } catch (err) {
    console.error("Failed to stop recording:", err);
  }
}

async function pauseRecording() {
  try {
    await invoke("pause_recording");
  } catch (err) {
    console.error("Failed to pause recording:", err);
  }
}

async function resumeRecording() {
  try {
    await invoke("resume_recording");
  } catch (err) {
    console.error("Failed to resume recording:", err);
  }
}

/** Save a PNG of the selected source. Allowed while idle and while recording. */
async function takeScreenshot() {
  const current = state();
  if (current.takingScreenshot) return;
  if (!current.selectedSourceId) {
    setState((prev) => ({ ...prev, error: "No source selected" }));
    return;
  }

  setState((prev) => ({ ...prev, takingScreenshot: true, error: null }));
  try {
    const path = await invoke<string>("take_screenshot", {
      sourceId: current.selectedSourceId,
      outputDir: current.outputDir,
    });
    setState((prev) => ({ ...prev, lastScreenshot: path }));
    if (screenshotBannerTimer) clearTimeout(screenshotBannerTimer);
    screenshotBannerTimer = setTimeout(() => {
      setState((prev) => ({ ...prev, lastScreenshot: null }));
      screenshotBannerTimer = null;
    }, SCREENSHOT_BANNER_MS);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error("Screenshot failed:", message);
    setState((prev) => ({ ...prev, error: `Screenshot failed: ${message}` }));
  } finally {
    setState((prev) => ({ ...prev, takingScreenshot: false }));
  }
}

async function toggleRecording() {
  const current = state();
  if (current.status === "idle") {
    await startRecording();
  } else if (current.status === "recording" || current.status === "paused") {
    await stopRecording();
  }
}

export function useRecorderStore() {
  return {
    state,
    checkFfmpeg,
    loadSources,
    setSelectedSource,
    setFps,
    setRecordAudio,
    setRecordMicrophone,
    setOutputDir,
    startRecording,
    stopRecording,
    pauseRecording,
    resumeRecording,
    toggleRecording,
    takeScreenshot,
  };
}

async function getDefaultOutputDir(): Promise<string | null> {
  try {
    const { join, videoDir } = await import("@tauri-apps/api/path");
    const videos = await videoDir();
    return await join(videos, "Tapeit");
  } catch {
    return null;
  }
}
