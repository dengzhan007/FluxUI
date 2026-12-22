# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity`
- **Branch**: `feat/shaders-frame-blend-rework`
- **Goal**: Full rework of FluxUI GPU shaders, frame blending (`GhostPass`), 2-pass bezel-masked screen glow (`GlowPass`), and non-pausing in-game live shader/frame-blend preview overlay, adapted from `linkslot` v1.4.5 for Pocket AIS (RK3562 / Mali-G52 GLES2 / 1024×768), plus read-only RK3562 display refresh-rate / VRR feasibility probing.

## Step 0: Apply Verified Handoff Patch (1 Command)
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
