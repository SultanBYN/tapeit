import { Component, For, Show, onMount } from "solid-js";
import { open } from "@tauri-apps/plugin-dialog";
import { useRecorderStore } from "../../stores/recorder";
import { Timer } from "./Timer";
import { SourcePicker } from "./SourcePicker";
import { AudioControls } from "./AudioControls";

export const RecorderPanel: Component = () => {
  const store = useRecorderStore();

  onMount(() => {
    void store.checkFfmpeg();
    store.loadSources();
  });

  const isIdle = () => store.state().status === "idle";
  const isRecording = () => store.state().status === "recording";
  const isPaused = () => store.state().status === "paused";
  const isEncoding = () => store.state().status === "encoding";

  async function pickOutputDir() {
    const selected = await open({
      directory: true,
      defaultPath: store.state().outputDir || undefined,
      title: "Choose save location",
    });
    if (selected) {
      store.setOutputDir(selected);
    }
  }

  function shortenPath(path: string): string {
    const parts = path.replace(/\\/g, "/").split("/");
    if (parts.length <= 3) return path;
    return ".../" + parts.slice(-2).join("/");
  }

  return (
    <div class="recorder-panel">
      {/* Source Selection */}
      <Show when={isIdle()}>
        <SourcePicker
          sources={store.state().sources}
          selectedId={store.state().selectedSourceId}
          onSelect={store.setSelectedSource}
          onRefresh={store.loadSources}
        />

        <AudioControls
          recordAudio={store.state().recordAudio}
          recordMicrophone={store.state().recordMicrophone}
          capabilities={store.state().audioCapabilities}
          onToggleAudio={store.setRecordAudio}
          onToggleMicrophone={store.setRecordMicrophone}
        />

        {/* FPS Selector */}
        <div class="card fps-card">
          <div class="label">Frame Rate</div>
          <div class="fps-options">
            <For each={[15, 24, 30, 60]}>
              {(fps) => (
                <button
                  class={`fps-btn ${store.state().fps === fps ? "active" : ""}`}
                  onClick={() => store.setFps(fps)}
                >
                  {fps}
                </button>
              )}
            </For>
          </div>
        </div>

        {/* Output Directory */}
        <div class="card output-card">
          <div class="label">Save to</div>
          <button class="output-path-btn" onClick={pickOutputDir} title={store.state().outputDir}>
            <span class="output-path-text">
              {store.state().outputDir ? shortenPath(store.state().outputDir) : "Choose folder..."}
            </span>
            <span class="output-path-icon">&#128193;</span>
          </button>
        </div>
      </Show>

      {/* Recording Timer */}
      <Show when={!isIdle()}>
        <Timer seconds={store.state().duration} />
      </Show>

      {/* Saved file path */}
      <Show when={isIdle() && store.state().outputPath}>
        <div class="saved-banner">
          Saved: {shortenPath(store.state().outputPath!)}
        </div>
      </Show>

      {/* Screenshot saved (auto-hides) */}
      <Show when={store.state().lastScreenshot}>
        <div class="saved-banner">
          Screenshot: {shortenPath(store.state().lastScreenshot!)}
        </div>
      </Show>

      {/* FFmpeg missing: persistent, recording disabled */}
      <Show when={store.state().ffmpegError}>
        <div class="error-banner ffmpeg-banner" role="alert">
          <strong>FFmpeg not found. Recording is disabled.</strong>
          <span>
            Install it ({ffmpegInstallHint()}) or set <code>TAPEIT_FFMPEG</code> to its path,
            then restart Tapeit. Screenshots still work.
          </span>
          <span class="ffmpeg-banner-detail">{store.state().ffmpegError}</span>
        </div>
      </Show>

      {/* Error display */}
      <Show when={store.state().error}>
        <div class="error-banner">{store.state().error}</div>
      </Show>

      {/* Controls */}
      <div class="controls">
        <Show when={isIdle()}>
          <button
            class="btn btn-record"
            onClick={store.startRecording}
            disabled={!store.state().selectedSourceId || !!store.state().ffmpegError}
            title={store.state().ffmpegError ? "FFmpeg not found" : "Start Recording"}
          >
            &#9679;
          </button>
          <button
            class="btn btn-icon btn-secondary btn-screenshot"
            onClick={store.takeScreenshot}
            disabled={!store.state().selectedSourceId || store.state().takingScreenshot}
            title="Take Screenshot (Ctrl+Shift+S)"
            aria-label="Take Screenshot"
          >
            <CameraIcon />
          </button>
        </Show>

        <Show when={isRecording()}>
          <button
            class="btn btn-icon btn-secondary"
            onClick={store.pauseRecording}
            title="Pause"
          >
            &#10074;&#10074;
          </button>
          <button
            class="btn btn-record recording"
            onClick={store.stopRecording}
            title="Stop Recording"
          >
            &#9632;
          </button>
        </Show>

        <Show when={isPaused()}>
          <button
            class="btn btn-icon btn-primary"
            onClick={store.resumeRecording}
            title="Resume"
          >
            &#9654;
          </button>
          <button
            class="btn btn-record"
            onClick={store.stopRecording}
            title="Stop Recording"
          >
            &#9632;
          </button>
        </Show>

        <Show when={isEncoding()}>
          <div class="encoding-indicator">Encoding video...</div>
        </Show>
      </div>
    </div>
  );
};

/** Install command for this OS; the installed app bundles FFmpeg, so this is mostly for dev builds. */
function ffmpegInstallHint(): string {
  const ua = navigator.userAgent;
  if (ua.includes("Windows")) return "winget install Gyan.FFmpeg";
  if (ua.includes("Mac")) return "brew install ffmpeg";
  return "sudo apt install ffmpeg";
}

const CameraIcon = () => (
  <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round">
    <path d="M2 5.5A1.5 1.5 0 0 1 3.5 4h1.6l1-1.5h3.8l1 1.5h1.6A1.5 1.5 0 0 1 14 5.5v6a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5z" />
    <circle cx="8" cy="8.5" r="2.5" />
  </svg>
);
