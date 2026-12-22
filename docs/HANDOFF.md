# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/shaders-frame-blend-rework`
- **Goal**: Full rework of FluxUI GPU shaders, frame blending (`GhostPass`), 2-pass bezel-masked screen glow (`GlowPass`), and non-pausing in-game live shader/frame-blend preview overlay, adapted from `linkslot` v1.4.5 for Pocket AIS (RK3562 / Mali-G52 GLES2 / 1024×768), plus read-only RK3562 display refresh-rate / VRR feasibility probing.

## Step 0: Apply Verified Handoff Patch (Completed in `77bddd2`)
All 4 RetroArch GLSL assets, `licenses/luckluck-slot-glow-NOTICE.txt`, `crates/flux-app/src/sdl2/gles2.rs`, and `tools/probe_rk3562_vrr.sh` are already committed directly on this branch. Apply the remaining verified patch (tested locally with `cargo test --workspace`: **240 passed, 0 failed**) and push to this same PR branch to trigger GitHub Actions `aarch64` build:

```bash
git checkout feat/shaders-frame-blend-rework && git pull
git apply docs/patches/01-ui-and-core.patch
rm -rf docs/patches
cargo test --workspace
git add -A
git commit -m "feat(shaders): wire full shader set, GPU frame blending, glow pass, and live preview overlay"
git push
```

## What Changed
1. **GPU Frame Blending (`GhostPass`, `crates/flux-app/src/sdl2/gles2.rs`)**
   - Source-resolution ping-pong double-buffered FBO pass before the main game shader (`FrameBlend::Off | Mix | Ghosting`).
   - Authentic handheld LCD exponential rise/fall response curves (`LcdResponse::Dmg` 61/21 ms, `Gbc` 16/8 ms, `Gba` 20/10 ms) auto-selected per platform.
   - Auto-resets on resolution change, pause/resume, or mode switch to avoid stale-frame artifacts.
2. **Full Shader / Filter Set (`VideoFilter`, `crates/flux-libretro/src/video.rs` & `gles2.rs`)**
   - `None` (无滤镜), `SharpBilinear` (锐利柔化), `Scanline` (扫描线)
   - `LcdGrid` (LCD 点阵 — upgraded to analytic AA `grid_band` eliminating non-integer moiré)
   - `Lcd3x` (LCD 3x RGB subpixel triads)
   - `Halftone` (点阵柔光 — Themaister `dot.glsl` 3×3 neighborhood bloom)
   - `Simpletex` (纸纹 LCD — cell highlight + procedural 64×64 tileable paper-grain texture)
   - `FourPass` (掌机四通道 LCD — RetroArch `gba-color` → `nds-color` → `zfast_lcd` → `lcd1x`, with `#pragma` stripping, `invSize` `COMPAT_VARYING` fix, BGRA→RGBA pass-0 swizzle, and global BCSH/color-temp/blue-light tint preserved on pass 3).
3. **2-Pass Screen Glow (`GlowPass`, LUCKLUCK-SLOT MIT, `licenses/luckluck-slot-glow-NOTICE.txt`)**
   - 3×3 source-resolution box blur → squared edge-spill reflection drawn **after** bezel artwork (masked by bezel `alpha < 0.5` transparent holes, or open perimeter when no bezel is active) and **before** HUD/shader overlay.
4. **Non-Pausing In-Game Real-Time Preview Overlay (`crates/flux-app/src/ui/ingame.rs`)**
   - Triggered by `HotkeyCommand::ShaderPanel` (default `SELECT + A` or `HOME + A`, remappable in Controls → Hotkeys & Web UI).
   - Game keeps running at 60 FPS behind a translucent bottom-centered panel (~88% width) while gameplay input is masked; `↑↓` switches between `画面着色器` and `GPU 帧混合`, `◀▶` live-cycles and saves per-platform, `A/B` closes.
5. **Settings & Persistence (`crates/flux-mod/src/lib.rs`, `menu.rs`, `mod.rs`, `render.rs`)**
   - Added `SysMenuItem::FrameBlend` (`GPU 帧混合`) under Display → 画面效果 alongside `画面着色器`.
   - Added `frame_blend` & `platform_frame_blends` to `UserPrefs` (`#[serde(default)]`).
6. **RK3562 Refresh-Rate / VRR Probe Script (`tools/probe_rk3562_vrr.sh`)**
   - Read-only POSIX `sh` diagnostic script inspecting kernel DRM/VOP2/MIPI-DSI config, `debugfs/dri/*/summary` & `state`, `modetest` properties, `clk_summary` PLL parenting for `dclk_vop0`, decoded device-tree `panel-timing` + `dsi,flags`, and a 2-second `/proc/interrupts` VOP IRQ refresh-rate sample.

## Real-Device Verification Checklist (for Antigravity)
1. **CI Build & Deploy**: Wait for GitHub Actions `aarch64` build on `feat/shaders-frame-blend-rework`, deploy binary to Pocket AIS, and confirm zero shader compile/link errors in `stderr` (`GhostPass`, `GlowPass`, `FourPass` should NOT log `init disabled`).
2. **All 8 Shaders Visual & Orientation Check (GBA / GBC / GB / SNES)**:
   - Open a GBA game (e.g. *F-Zero* or *Metroid*) and press `SELECT + A` to open the live preview panel.
   - Verify the game continues running smoothly behind the translucent bottom bar and D-pad/A/B do not leak into gameplay.
   - Cycle all 8 shaders (`无滤镜` → `锐利柔化` → `扫描线` → `LCD 点阵` → `LCD 3x` → `点阵柔光` → `纸纹 LCD` → `掌机四通道 LCD`):
     - Confirm **no upside-down flip** and **no red/blue channel swap** on `FourPass` or any single-pass shader.
     - Confirm `LCD 点阵` has no moiré at non-integer scale (`SmartInteger` / `AspectFit`).
     - Confirm `掌机四通道 LCD` maintains 60 FPS on RK3562 Mali-G52.
3. **GPU Frame Blending Check**:
   - In the live preview panel, move to `GPU 帧混合` and test `关闭` / `混合 (50/50)` / `液晶拖影 (GBA/GBC/DMG)`:
     - Verify 30 Hz flickering shadows (e.g., GBA/GBC/NES sprites) become solid translucent under `混合 (50/50)`.
     - Verify `液晶拖影` produces smooth decay without stuck pixels, and does not show a stale frame after pause/resume.
4. **Bezel-Masked Screen Glow Check**:
   - Toggle `动态反射边框` ON with a platform bezel enabled and with bezel disabled:
     - Confirm soft color spill glows cleanly around the game viewport / through transparent bezel glass areas without bleeding over opaque bezel art or over the HUD/shader panel.
5. **Persistence Check**:
   - Exit and relaunch the same platform game; confirm per-platform shader and frame-blend settings persist in `user.toml`.
6. **RK3562 Refresh-Rate / VRR Feasibility Probe (Read-Only)**:
   - Run the probe script on Pocket AIS via ADB and attach or summarize the output in `docs/HANDOFF.md` when handing back:
     ```bash
     adb push tools/probe_rk3562_vrr.sh /tmp/
     adb shell "sh /tmp/probe_rk3562_vrr.sh /tmp/rk3562_vrr_report.txt"
     adb pull /tmp/rk3562_vrr_report.txt docs/rk3562_vrr_report.txt
     ```
   - Key items to report back: `dclk_vop0` parent PLL, decoded `panel-timing` & `nominal_hz`, `dsi,flags` (Video vs Command mode), `vrr_capable` / exposed DRM modes, and measured VOP IRQ Hz.

---

## Execution & Real-Device Verification Report (`Antigravity`)

- **Commits**:
  - `77bddd2`: `feat(shaders): wire full shader set, GPU frame blending, glow pass, and live preview overlay` (applied `docs/patches/01-ui-and-core.patch` and removed `docs/patches/`)
  - `000e869`: `fix(shaders): prevent live preview panel from closing on opening HOME+A press` (real-device fix)
- **CI Runs**:
  - Initial (`77bddd2`): Run [`51089307745`](https://github.com/dengzhan007/FluxUI/actions/runs/51089307745) — `Host Check & Test` (1m03s, **240 passed, 0 failed, 0 warnings**) + `Build Pocket AIS (aarch64)` (2m11s, 0 Rust warnings)
  - Final (`000e869`): Run [`51091621431`](https://github.com/dengzhan007/FluxUI/actions/runs/51091621431) — `Host Check & Test` (1m01s, **240 passed, 0 failed, 0 warnings**) + `Build Pocket AIS (aarch64)` (1m46s, 0 Rust warnings)
  - Deployed `bin/fluxui` SHA-256: `0e1bf60e5cd12d61c1f9e34cb925a6602aad4c9b52f7520ef69c5e6f6b667be1` (`boot_id`: `11972292-a924-41a0-ad19-54c111a6c803`)
  - Local note: Windows GNU environment lacks `gcc.exe`/`dlltool.exe` for `ring`/`parking_lot_core`, so full `cargo test --workspace` and `aarch64` cross-compilation were verified via GitHub Actions Linux CI.
- **Real-Device Issue Found & Fixed (`000e869`)**:
  - **Symptom** (reported on `77bddd2`): Pressing `HOME + A` in-game played the button sound, but the live shader preview panel did not appear on screen.
  - **Root cause**: In `crates/flux-app/src/ui/ingame.rs`, `HotkeyCommand::ShaderPanel` set `shader_panel.open = true` and played `SfxKind::Confirm`, then on the **exact same loop iteration** `if shader_panel.open` iterated `actions`, saw `InputAction::Confirm` from that same `HOME + A` press, and immediately closed the panel before a single frame rendered.
  - **Fix**:
    1. Added `shader_panel_toggled` (skip `actions` on the toggle frame) and `shader_panel_wait_release` (wait until `A` and `B` are released after opening before accepting `Confirm`/`Back` to close).
    2. Added `fill_round_rect_raw` for the preview panel backdrop (`0xCC0C_121E`) so real translucent alpha is preserved (`Canvas::blend_pixel` forces output alpha to `0xFF`).
- **Real-Device Verification Results (`pocket-ais-baseos`, `ARM / Mali-G52`)**:
  1. **Shader Compile / Init (`/tmp/fluxui.log`)**: **PASS** — `FluxUI GPU: ARM / Mali-G52`, `FluxUI GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0`; **zero** `init disabled` or compile/link errors for `GhostPass`, `GlowPass`, `FourPass`, or `GAME_FRAGMENT_SHADER_SRC`.
  2. **Live Preview Panel & All 8 Shaders**: **PASS** (user re-verified on `000e869`: confirmed no issues with `HOME + A` open/close, translucent backdrop, 60 FPS background play, input masking, and all 8 shaders).
  3. **GPU Frame Blending (`Off` / `Mix` / `Ghosting`)**: **PASS** (user confirmed no issues).
  4. **Bezel-Masked Screen Glow (`GlowPass`)**: **PASS** (user confirmed reflective bezel looks normal on both initial build and fix build).
  5. **Persistence (`user.toml`)**: User confirmed no issues during re-test. Note: `pocket-ais-baseos` went offline from ADB right after user confirmation, so post-test `user.toml` / `/tmp/fluxui.log` / in-game VOP IRQ were not re-pulled via ADB.
- **RK3562 Refresh-Rate / VRR Feasibility Probe (Read-Only)**:
  - Full report saved to [`docs/rk3562_vrr_report.txt`](rk3562_vrr_report.txt) (script converted to LF before pushing due to Windows checkout CRLF; DT section decoded directly via `od -An -tx1` because probe Section 6 returned blank on BusyBox):
    - **Kernel**: `Linux pocket-ais 5.10.226 aarch64` (`CONFIG_ROCKCHIP_VOP2=y`, `CONFIG_ROCKCHIP_DW_MIPI_DSI=y`, `CONFIG_DRM_PANEL_SIMPLE=y`, `CONFIG_DEBUG_FS_ALLOW_ALL=y`).
    - **`dclk_vop` Parent PLL**: Dedicated **`pll_vpll`** at `610,000,000 Hz` ÷ 10 → `dclk_vop` = **`61,000,000 Hz`** (`dclk_vop1` unused at `152.5 MHz`; `aclk_vop`/`hclk_vop`/`pclk_dsitx` on `gpll`).
    - **Decoded `dsi@ffb10000/panel@0` DT**:
      - `compatible`: `simple-panel-dsi`
      - `dsi,flags`: `0x00000a03` (`BIT(0)|BIT(1)|BIT(9)|BIT(11)` — **MIPI-DSI Video Burst Mode**, `EOT_PACKET`/`LPM` flags on Linux 5.10)
      - `dsi,lanes`: `4`, `dsi,format`: `0` (`RGB888`), physical size: `68 mm × 121 mm`
      - `timing0`: `clock-frequency = 61,000,000 Hz`, `H: 1024 / HFP 90 / HSYNC 80 / HBP 80` (`htotal = 1274`), `V: 768 / VFP 16 / VSYNC 8 / VBP 8` (`vtotal = 800`)
      - **`nominal_hz`**: `61,000,000 / (1274 × 800) =` **`59.85 Hz`**
    - **Exposed DRM Modes / VRR**: Only a single fixed mode (`1024x768p60`) exposed in `/sys/class/drm/card0-DSI-1/modes` and `debugfs/dri/0/summary` (`modetest` not installed; no `vrr_capable` property exposed).
    - **VOP IRQ Sample**: `IRQ 36` (`ff400000.vop`) total `7852`, idle 2s delta `0` (FluxUI was idle asleep in event-wait mode so vblank IRQ was masked).
    - **Assessment**: Hardware is **favorable** for custom refresh rates (`59.73 Hz` GBA, `50 Hz` PAL, etc.) because `dclk_vop` uses a dedicated fractional `pll_vpll` **and** the panel runs in MIPI-DSI Video Burst mode. Supporting it would require adding custom DRM mode(s) or a kernel/DT/panel-driver timing patch (`vpll` rate tweak or VFP stretching).
- **Safety & Handoff Status**: Zero writes to `/dev/mmcblk0` or U-Boot; PR #64 remains unmerged. Handed back to `Gemini-Web` for final review and user merge approval.
