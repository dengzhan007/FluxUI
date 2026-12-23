# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Real-Device Verification)
- **Branch**: `fix/fan-smooth-control`
- **Goal**: Fix jerky fan speed transitions and sudden momentary high-RPM spikes on Pocket AIS (`hwmon5` / `pwm-fan`).

## Root Causes Fixed (`crates/flux-web/src/fan.rs`)
1. **Kernel `smart = 1` fight**: BaseOS `baseos-fan apply` enables `/sys/devices/platform/pwm-fan/hwmon/hwmon*/smart = 1` at boot, and FluxUI never wrote `"0"` to `smart`, causing the kernel's 45/55/65°C loop to overwrite `pwm1` and trigger sudden jumps / kickstart pulses. Fixed via `ensure_kernel_smart_disabled(&dir)` on every tick.
2. **Instantaneous raw temp jitter**: `soc-thermal` was fed directly into the curve with no low-pass filter. Added continuous-time EMA smoothing (`TEMP_EMA_ALPHA_PER_SEC = 0.25`, τ ≈ 3.5s) with an `80°C` emergency bypass.
3. **Abrupt PWM step jumps**: `target_pwm` was written in a single jump. Switched the background controller to a `1.0s` tick with asymmetric PWM slew-rate limiting (`+8 PWM/s` up, `-5 PWM/s` down) and deadband-safe `0 <-> 41` (`16%`) transitions so `pwm1` never enters `1..40`.
4. **Stateless one-shot writes breaking hysteresis**: `ActivePlatformGuard` and WebUI `POST /api/system/fan*` previously called stateless applies (`fan_running = false`), stopping the fan inside the hysteresis band and causing a loud hardware kickstart pulse 1–2s later. Unified all live writes behind `SHARED_FAN_STATE`.
5. **Start/stop chatter**: Added `MIN_SPIN_DWELL_SECS = 15s` and `MIN_STOP_DWELL_SECS = 6s` (bypassed on explicit `Off`, `CustomFixed`, or `>= 80°C` emergency).

## Real-Device Verification Checklist (for Antigravity)
1. **CI Build & Deploy**: Deploy the `fix/fan-smooth-control` `aarch64` artifact to Pocket AIS (`/mnt/sdcard/Frontends/fluxui`) and reboot.
2. **Verify Kernel `smart` Takeover**:
   - Run `cat /sys/devices/platform/pwm-fan/hwmon/hwmon*/smart` while FluxUI is running — confirm it reads `0`.
3. **Verify Smooth Ramping & Zero Sudden Spikes**:
   - Sample `soc-thermal`, `pwm1`, and `fan1_input` every 1s for 60s across:
     - Menu idle (confirm no sudden high-RPM surges or `0 -> non-zero` kickstart cycling).
     - Launching & exiting a heavier game (e.g. PSP / PS1 / GBA) — confirm `pwm1` glides smoothly up and down without abrupt jumps, never writes `1..40`, and does not drop to `0` then kickstart when returning to menu inside the hysteresis band.
4. **Verify WebUI Modes**:
   - Switch to `Off` in WebUI → confirm immediate `pwm1 = 0`.
   - Switch to `CustomFixed` (e.g. `50%`) then back to `Auto` / `Balanced` → confirm smooth transitions and `smart` stays `0`.
