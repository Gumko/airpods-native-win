# AirPods Pro 3 playback buffer

Enable Studio while connected to AirPods Pro 3 through the Tier 1 proxy. Use matching versions of the app and service. In **Low latency**, select a target for Bluetooth stereo playback. The microphone, motion sensor, OpenTrack and Spatial Stereo can all stay off. Other AirPods models do not expose this control.

| Selection | Behavior |
| --- | --- |
| Default | Leaves the earbuds alone on startup. After an override, requests the observed normal setting of 150 ms. |
| 80 ms | Requests an intermediate buffer. Try this if 60 ms causes dropouts. |
| 60 ms | Requests the shortest buffer observed during spatial playback on the test pair. |
| 40 ms | Shorter target tested with shared and exclusive Windows AAC. |
| 30 ms* | Experimental. Can be slower than 40 ms and may cause dropouts. |

The highlighted button shows the request registered by the service. The value describes the earbud jitter buffer. It does not measure total playback latency.

## Comparing the presets

Use the same stereo endpoint and volume throughout. After each selection, including **Default**, pause all playback long enough for Windows to suspend Bluetooth stereo, then resume. An application that keeps a silent stream open can prevent this transition. Try an interactive sound source where an action produces an immediate sound. Video players may compensate for the audio delay. Check for dropouts as well as responsiveness.

In console mode, look for `[aap] A2DP jitter buffer request sent` after the preset changes. This confirms a completed write to the Bluetooth controller. An independent report from the earbuds, if received, appears in app diagnostics as `AirPods reported jitter buffer`. The test pair did not echo this setting. An acoustic measurement needs a separate, synchronized reference for the action and the sound at the earbud.

## Session behavior

- The service writes the target once AAP is ready, even while idle. A normal AVDTP suspend and restart leave the target in place. Closing, aborting or losing the media stream requests Standard until the next stream is configured or you make a new selection.
- Choosing **Default**, disabling Studio or losing the owning client releases the override. A physical disconnection clears the request. A new Studio session starts on **Default**.
- The service enables the controls for the active Windows console session when it can match product ID `0x2027` to the paired Bluetooth address. If the controls are unavailable, check the session, pairing and service version.
- If another client owns the setting, close its Studio session and select the desired preset again. If the service does not reply within two seconds, Studio clears the highlight and lets you retry. A newer selection made while waiting goes through after the reply or timeout.
- The proxy makes up to three attempts per buffer change if USB writes fail. It checks the current request and playback state before retrying. When entering game mode, it tries to restore the standard buffer before closing AAP and continues to observe A2DP signaling.
- Studio pauses the built-in Keep-Alive while a low target is selected. If you restore Default during playback, Keep-Alive waits for a natural pause before restarting. Your saved preference is unchanged. This experiment leaves the Windows codec, controller flush timeout, WASAPI format and system volume unchanged.

## Measurements on one pair

On firmware 9B47 we observed 60, 80 and 150 ms in control messages from macOS (AAP opcode `0x0009`, control ID `0x0B`, little-endian 32-bit milliseconds). The shorter targets are experimental.

On Windows AAC at 256 kb/s VBR, a separate test program sent requests during continuous playback and at AVDTP SUSPEND. All five measured targets produced lower acoustic latency after a pause. For example, the 40 ms target measured 274.65 ms during continuous shared playback and 164.91 ms after a pause. With exclusive output it measured 233.95 and 126.89 ms respectively. These figures include microphone capture. Each condition used one transition on a single pair, so the results cannot establish a best preset or long-term stability.

A follow-up sent 60, 40 and 60 ms while playing and restored 150 ms between them. The target stayed in place across each pause. All six post-restart probes showed the expected direction of change in the Bluetooth delay report. This separate transport test did not measure sound at the ear. The first probe repeated the request, so the exact moment the firmware applied it remains unknown.
