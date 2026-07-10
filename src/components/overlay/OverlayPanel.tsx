import { Component, Show, createSignal, onCleanup, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

export const OverlayPanel: Component = () => {
  const [seconds, setSeconds] = createSignal(0);
  const [isPaused, setIsPaused] = createSignal(false);
  const [isStopping, setIsStopping] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let timerInterval: ReturnType<typeof setInterval> | null = null;

  onMount(() => {
    startTimer();

    // Listen for shortcut-triggered pause/resume so overlay UI stays in sync
    listen("recording-paused", () => {
      setIsPaused(true);
    });
    listen("recording-resumed", () => {
      setIsPaused(false);
    });
  });

  onCleanup(() => {
    stopTimer();
  });

  function startTimer() {
    timerInterval = setInterval(() => {
      if (!isPaused()) {
        setSeconds((s) => s + 1);
      }
    }, 1000);
  }

  function stopTimer() {
    if (timerInterval) {
      clearInterval(timerInterval);
      timerInterval = null;
    }
  }

  function formatTime(totalSeconds: number): string {
    const hrs = Math.floor(totalSeconds / 3600);
    const mins = Math.floor((totalSeconds % 3600) / 60);
    const secs = totalSeconds % 60;
    const pad = (n: number) => n.toString().padStart(2, "0");
    if (hrs > 0) return `${pad(hrs)}:${pad(mins)}:${pad(secs)}`;
    return `${pad(mins)}:${pad(secs)}`;
  }

  async function handlePauseResume() {
    try {
      if (isPaused()) {
        await invoke("resume_recording");
        setIsPaused(false);
      } else {
        await invoke("pause_recording");
        setIsPaused(true);
      }
    } catch (err) {
      console.error("Pause/resume failed:", err);
      setError(String(err));
    }
  }

  async function handleStop() {
    if (isStopping()) return;
    setIsStopping(true);
    stopTimer();

    try {
      await invoke("stop_recording");
    } catch (err) {
      console.error("Stop recording failed:", err);
      setError(String(err));
    }

    // Always clean up UI even if stop_recording errored.
    // IMPORTANT: restore_main MUST run before hide_overlay, because
    // hide_overlay closes this window and destroys the JS context —
    // any invoke() after it would never execute.
    try {
      await emit("recording-stopped");
      await invoke("restore_main");
    } catch {
      /* best effort */
    }
    // This is the last call — closing this window kills our JS context.
    try {
      await invoke("hide_overlay");
    } catch {
      /* window is closing, errors expected */
    }
  }

  function handleDrag() {
    getCurrentWindow().startDragging();
  }

  return (
    <div class="overlay">
      {/* Drag region: ONLY the dot + timer area — NOT the buttons */}
      <div class="overlay-drag-region" onMouseDown={handleDrag}>
        {/* Recording indicator dot */}
        <div class={`overlay-dot ${isPaused() ? "paused" : ""}`} />

        {/* Timer */}
        <span class="overlay-timer">{formatTime(seconds())}</span>
      </div>

      {/* Controls — completely outside the drag region */}
      <div class="overlay-controls">
        <button
          class="overlay-btn overlay-btn-pause"
          type="button"
          onMouseDown={(e) => e.stopPropagation()}
          onClick={handlePauseResume}
          title={isPaused() ? "Resume" : "Pause"}
          disabled={isStopping()}
        >
          <Show when={isPaused()} fallback={<PauseIcon />}>
            <PlayIcon />
          </Show>
        </button>

        <button
          class="overlay-btn overlay-btn-stop"
          type="button"
          onMouseDown={(e) => e.stopPropagation()}
          onClick={handleStop}
          title="Stop Recording"
          disabled={isStopping()}
        >
          <StopIcon />
        </button>
      </div>

      {/* Show IPC errors on screen for debugging */}
      <Show when={error()}>
        <div class="overlay-error">{error()}</div>
      </Show>
    </div>
  );
};

const PauseIcon = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="currentColor">
    <rect x="2" y="1" width="3.5" height="12" rx="1" />
    <rect x="8.5" y="1" width="3.5" height="12" rx="1" />
  </svg>
);

const PlayIcon = () => (
  <svg width="14" height="14" viewBox="0 0 14 14" fill="currentColor">
    <path d="M3 1.5v11l9-5.5z" />
  </svg>
);

const StopIcon = () => (
  <svg width="12" height="12" viewBox="0 0 12 12" fill="currentColor">
    <rect x="1" y="1" width="10" height="10" rx="2" />
  </svg>
);
