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

export interface RecorderState {
  status: RecordingStatus;
  sources: CaptureSource[];
  selectedSourceId: string | null;
  fps: number;
  recordAudio: boolean;
  recordMicrophone: boolean;
  outputDir: string;
  outputPath: string | null;
  duration: number;
  error: string | null;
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
};

// --- Singleton store (module-level signals) ---

const [state, setState] = createSignal<RecorderState>({ ...DEFAULT_STATE });
let timerInterval: ReturnType<typeof setInterval> | null = null;

// Listen for stop event from overlay or global shortcut
// Recording is stopped but encoding is still in progress
listen("recording-stopped", () => {
  stopTimer();
  setState((prev) => ({ ...prev, status: "encoding" }));
});

// Listen for recording-saved event from backend — encoding is done, ready for new recording
listen<string>("recording-saved", (event) => {
  setState((prev) => ({ ...prev, status: "idle", outputPath: event.payload }));
});

// Listen for pause/resume events from global shortcut
listen("recording-paused", () => {
  stopTimer();
  setState((prev) => ({ ...prev, status: "paused" }));
});

listen("recording-resumed", () => {
  startTimer();
  setState((prev) => ({ ...prev, status: "recording" }));
});

async function loadSources() {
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
  setState((prev) => ({ ...prev, recordAudio: value }));
}

function setRecordMicrophone(value: boolean) {
  setState((prev) => ({ ...prev, recordMicrophone: value }));
}

function setOutputDir(dir: string) {
  setState((prev) => ({ ...prev, outputDir: dir }));
}

function startTimer() {
  setState((prev) => ({ ...prev, duration: 0 }));
  timerInterval = setInterval(() => {
    setState((prev) => ({ ...prev, duration: prev.duration + 1 }));
  }, 1000);
}

function stopTimer() {
  if (timerInterval) {
    clearInterval(timerInterval);
    timerInterval = null;
  }
}

async function startRecording() {
  const current = state();
  if (!current.selectedSourceId) {
    setState((prev) => ({ ...prev, error: "No source selected" }));
    return;
  }

  try {
    setState((prev) => ({ ...prev, error: null }));

    const config: RecordingConfig = {
      source_id: current.selectedSourceId,
      fps: current.fps,
      output_dir: current.outputDir,
      record_audio: current.recordAudio,
      record_microphone: current.recordMicrophone,
    };

    const outputPath = await invoke<string>("start_recording", { config });
    setState((prev) => ({
      ...prev,
      status: "recording",
      outputPath,
    }));
    startTimer();

    // Poll for backend errors shortly after start (encoder may fail in background thread)
    setTimeout(async () => {
      const err = await invoke<string | null>("get_last_error");
      if (err) {
        stopTimer();
        setState((prev) => ({ ...prev, status: "idle", error: err }));
        try {
          await invoke("hide_overlay");
          await invoke("restore_main");
        } catch { /* overlay may not exist yet */ }
        return;
      }
    }, 1500);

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
    await invoke("stop_recording");
    stopTimer();
    setState((prev) => ({ ...prev, status: "idle" }));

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
    stopTimer();
    setState((prev) => ({ ...prev, status: "paused" }));
  } catch (err) {
    console.error("Failed to pause recording:", err);
  }
}

async function resumeRecording() {
  try {
    await invoke("resume_recording");
    startTimer();
    setState((prev) => ({ ...prev, status: "recording" }));
  } catch (err) {
    console.error("Failed to resume recording:", err);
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
