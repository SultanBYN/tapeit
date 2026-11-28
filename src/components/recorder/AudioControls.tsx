import { Component, Show } from "solid-js";
import type { AudioCapabilities, SupportInfo } from "../../stores/recorder";

interface AudioControlsProps {
  recordAudio: boolean;
  recordMicrophone: boolean;
  capabilities: AudioCapabilities;
  onToggleAudio: (value: boolean) => void;
  onToggleMicrophone: (value: boolean) => void;
}

interface AudioRowProps {
  label: string;
  checked: boolean;
  support: SupportInfo;
  onToggle: (value: boolean) => void;
}

const AudioRow: Component<AudioRowProps> = (props) => {
  const disabled = () => !props.support.supported;
  const reason = () => (disabled() ? props.support.reason ?? "Not available" : undefined);

  return (
    <div class={`audio-row ${disabled() ? "disabled" : ""}`} title={reason()}>
      <div class="audio-text">
        <span class="audio-label">{props.label}</span>
        <Show when={disabled()}>
          <span class="audio-reason">{reason()}</span>
        </Show>
      </div>
      <button
        class={`toggle ${props.checked && !disabled() ? "active" : ""}`}
        onClick={() => props.onToggle(!props.checked)}
        role="switch"
        aria-checked={props.checked && !disabled()}
        aria-label={props.label}
        disabled={disabled()}
      />
    </div>
  );
};

export const AudioControls: Component<AudioControlsProps> = (props) => {
  return (
    <div class="card audio-controls">
      <div class="label">Audio</div>

      <AudioRow
        label="System Audio"
        checked={props.recordAudio}
        support={props.capabilities.system}
        onToggle={props.onToggleAudio}
      />

      <AudioRow
        label="Microphone"
        checked={props.recordMicrophone}
        support={props.capabilities.microphone}
        onToggle={props.onToggleMicrophone}
      />
    </div>
  );
};
