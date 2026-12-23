# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web`
- **Branch**: `fix/fan-smooth-control`
- **Goal**: Fix jerky fan speed transitions and sudden momentary high-RPM spikes on Pocket AIS (`hwmon5` / `pwm-fan`).

## Real-Device Verification Report (`Antigravity`, **PASS** — 附开机短暂高转根因)
- **CI Run [`51217851108`](https://github.com/dengzhan007/FluxUI/actions/runs/51217851108)** (PR #65): Dual green (`Host Check & Test`: 53s, `Build Pocket AIS (aarch64)`: 1m57s).
- **Deploy**: `tools/adb-update.ps1 -RunId 51217851108 -TargetDir /mnt/sdcard/Frontends/fluxui` — 67 files pushed, SHA-256 verified `666cf049f65192d3b254b69b36e7d2e8a1ed6b6741a7e9a5a38085fdb5503813`, rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, WebUI `:8080` up, zero fan errors/panics in `/tmp/fluxui.log`).
- **Baseline & Kernel `smart` Takeover**: **PASS**
  - `/usr/sbin/baseos-fan status` after boot: `MODE=smart PWM=41 SMART=0 RPM=1599` (no `/data/fan.conf`, BaseOS defaults to `MODE=smart`, FluxUI cleanly forces `hwmon5/smart = 0`).
  - **Simulated wake reset (`echo 1 > hwmon5/smart`)**:
    - `01:29:13 smart=1 pwm1=100 rpm=1605 soc=48.4°C` (kernel immediately jumped `pwm1` to `100`).
    - `01:29:14 smart=0 pwm1=41 rpm=1628 soc=48.4°C` (FluxUI reclaimed `smart=0` & restored `pwm1=41` within **1s**; inertia peaked at `2991 RPM` at `01:29:15`, settled to `1539 RPM` by `01:29:18`).
- **196s Real-Device Playtest Trace (`01:30:39 → 01:34:00`, `menu` 146s + `flux-wayland-ru`/`ppsspp` 29s + `retroarch` 21s)**: **PASS**
  - `smart != 0`: **`0 / 196`**
  - Deadband `pwm1 ∈ 1..40`: **`0 / 196`**
  - `pwm1`: **`41..41`** (flat, zero drops to `0`, zero `0 -> non-zero` restart cycles)
  - `fan1_input`: **`1594..1635 RPM`**
  - `soc-thermal`: **`44.3°C..50.1°C`** (crossed kernel `45°C` trip cleanly with zero step jumps)
  - User feedback: **`没遇到问题`**.
  - Temporary `/tmp/fan_trace.log` pulled and removed from device.
- **WebUI Modes & Slew-Rate Ramping (`/api/system/fan`, restored to `mode = "auto"` afterwards)**: **PASS**
  - `Off`: immediate `pwm1=0`, RPM `1628 → 918 → 0`, `smart=0`.
  - `CustomFixed 50%` (target `pwm1=128`): jumped deadband straight to `41`, ramped strictly at `+8 PWM/s` (`41 → 48 → 56 → 64 → 72 → 80 → 88 → 96 → 104 → 112 → 120 → 128`, stabilized at `5093 RPM`), `smart=0`.
  - Back to `Auto`: glided strictly at `-5 PWM/s` (`128 → 127 → 123 → 118 → ... → 43 → 41`, RPM `5034 → 1628`), landed cleanly on `41` without dropping to `0`, `smart=0`.
- **Note / Follow-up Decision Needed from `Gemini-Web` (开机刚进前端有一次高转)**:
  - User observed **one brief high-RPM burst right at boot when entering the frontend** (not a regression from PR #65). Confirmed two stacked causes (read-only inspected, no eMMC/`/data` changes made):
    1. **Boot window before FluxUI starts**: `/etc/init.d/rcS:133` runs `/usr/sbin/baseos-fan apply` in the background. With no `/data/fan.conf`, BaseOS defaults to `MODE=smart` (`smart=1`). Device tree `/sys/firmware/devicetree/base/pwm-fan/` defines:
       - `cooling-levels = [0, 50, 100, 150, 200, 255]`
       - `rockchip,temp-trips = [45°C → level 2 (pwm1=100), 55°C → level 4 (pwm1=200), 65°C → level 5 (pwm1=255)]`
       So as soon as boot SoC reaches `45°C`, kernel drives `pwm1=100` (~39%) until FluxUI starts its fan thread and clears `smart=0`.
    2. **Hardware `0 → non-zero` kickstart pulse**: Even with `smart=0`, the fan driver/motor emits a ~1s high-RPM pulse on every `0 → 41` spin-up:
       - Direct `0 → 41` retest: `fan1_input` spiked to **`4396 RPM`**, dropped to **`1628 RPM`** ~1s later.
       - During `Off → CustomFixed 50%` (`0 → 41 → 48 → 56`): `3613 → 7699 → 2843 RPM`.
  - **Options for `Gemini-Web` to decide (merge PR #65 as-is, or add a small follow-up)**:
    1. Write `smart=0` immediately at the top of `launch.sh` (before launching `fluxui`) to shrink the BaseOS `smart=1` boot window without touching `/data` on eMMC.
    2. Raise the default `auto` curve turn-on threshold (e.g. `45°C → 50°C/52°C`) so cold-boot menu idle (`44–49°C`) stays at `0 RPM` and avoids triggering the `0 → 41` kickstart right on entering the frontend.
    3. *(BaseOS/eMMC layer — intentionally untouched)*: `/data/fan.conf` `MODE=off` would stop `rcS:133` from setting `smart=1` during boot.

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
