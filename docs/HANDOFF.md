# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/shaders-frame-blend-rework`
- **Goal**: Enlarge and expand the non-pausing `HOME + A` live display preview panel (`实时画面预览`) with all core in-game display controls, hold-`X` temporary hide, and unified `遮罩` / `动态反射遮罩` wording on top of PR #64 (`000e869`).

## Round 2 Execution & Verification Report (`Antigravity`, **PASS**)
- **Patch applied**: `docs/patches/02-live-display-panel.patch` applied cleanly (`5 files changed, +464 / -842`), `docs/patches` removed, committed as [`fa1b21c`](https://github.com/dengzhan007/FluxUI/commit/fa1b21c) and pushed to `feat/shaders-frame-blend-rework`.
- **CI Run [`51210214255`](https://github.com/dengzhan007/FluxUI/actions/runs/51210214255)**: Dual green
  - `Host Check & Test`: 39s
  - `Build Pocket AIS (aarch64)`: 1m37s
- **Deploy**: `tools/adb-update.ps1 -RunId 51210214255 -TargetDir /mnt/sdcard/Frontends/fluxui` — 67 files pushed, verified SHA-256 `4c98d56f9d1fd2a8f690c58e457320b3ce14b01334d23fb2eee06f6ad049c31b`, rebooted cleanly.
- **Automated Checks**:
  - `ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, `primary=NotoSansCJKsc-Regular.otf fallbacks=2`.
  - WebUI (`:8080`, via `adb forward` then removed): `实时画面预览` = `True`, `实时着色器预览` = `False`.
  - Post-test `/tmp/fluxui.log`: zero shader/GLES2 errors across GBA (`mGBA`), GB (`Gambatte`, launched twice), and NDS (`DraStic`).
  - Post-test `user.toml` persistence confirmed (`reflective_bezel = false`, `platform_bezels` cleared from `gba = "off"`, `platform_filters.gb = "simpletex"`, `platform_filters.gba = "lcd3x"`, `platform_frame_blends.gb/gba = "ghosting"`, `platform_aspect.gba = "smart_integer"`).
- **Real-Device Visual Acceptance (User)**:
  1. Panel size, typography, scrolling (GBA 7 items & GB 8 items, `↑↓` / `L1/R1`, scrollbar): **PASS**
  2. Live 60 FPS switching, bezel hot-reload (`关闭 → 自动 → PNG`), `动态反射遮罩` / `画面比例` / `掌机校色` / `GB 调色板` / `护眼滤蓝光` & persistence: **PASS**
  3. Hold-`X` peek hide (`松开 X 恢复面板` pill & instant restore): **PASS**
  4. Unified Display menu labels (`遮罩总开关` / `平台遮罩` / `动态反射遮罩`, group `遮罩`): **PASS**
  - User feedback: `没有问题`. PR #64 is ready for `Gemini-Web` review / user-approved merge.

---

## Step 1: Apply Verified Patch `02-live-display-panel.patch` (Completed on `fa1b21c`)
Verified bit-for-bit against `000e869` (`git apply --check` passed) and tested locally (`cargo test --workspace`: **241 passed, 0 failed**):

```bash
git checkout feat/shaders-frame-blend-rework && git pull
git apply docs/patches/02-live-display-panel.patch
rm -rf docs/patches
git add -A
git commit -m "feat(ingame): enlarge live display preview panel, add full display options & hold-X peek hide"
git push
```

## What Changed in Round 2
1. **Enlarged Live Display Panel (`crates/flux-app/src/ui/ingame.rs`)**
   - Width expanded to **`92%`** (~942 px), height **`392 px`** (bottom-centered, 5 visible rows × `56 px` row height + `8 px` gap + vertical scrollbar), leaving ~47% of the screen unobstructed above the panel.
   - Fonts enlarged to **Title `26`**, **Option Label `25`**, **Value `24`**, **Hint `19`** (all via `theme.scaled_font(...)`).
   - Header shows current index (`实时画面预览 (1/7)` or `(1/8)` on GB) and hint `↑↓ 选行 · ◀▶ 调节 · 按住 X 隐藏 · B 关闭`.
2. **Expanded Live Options (all instant 60 FPS preview + auto-saved to `user.toml`)**
   - `画面着色器` (8 shaders, per-platform)
   - `GPU 帧混合` (`关闭 / 混合 / 液晶拖影`, per-platform)
   - `画面比例` (`AspectMode`, per-platform)
   - `遮罩` (`关闭 / 自动 / <platform PNGs>`, live hot-reloads via `presenter.upload_bezel` / `presenter.clear_bezel`)
   - `动态反射遮罩` (`开启 / 关闭`, live toggles `GlowPass`)
   - `掌机校色` (`HandheldColorMode`, live)
   - `GB 调色板` (shown only on `gb` platform, live)
   - `护眼滤蓝光` (`BlueLightFilter`, live)
   - `L1 / R1` jumps 3 rows; `B` (or `HOME + A`) closes; keeps `shader_panel_toggled` + `shader_panel_wait_release` anti-bounce guard.
3. **Hold-`X` Temporary Peek Hide**
   - Holding physical `X` hides the main panel immediately and shows only a compact bottom-right pill (`松开 X 恢复面板`); releasing `X` restores the panel immediately.
4. **Unified Naming (`menu.rs`, `controls.rs`, `ingame.rs`, `index.html`)**
   - System Menu (`Display`): `边框覆盖` → `遮罩总开关`, `动态反射边框` → `动态反射遮罩`, group header `遮罩与边框` → `遮罩`.
   - Hotkeys / Web UI: `实时着色器预览` → `实时画面预览`.

## Real-Device Verification Checklist (Round 2, for Antigravity)
1. **CI Build & Deploy**: Wait for GitHub Actions `aarch64` build and deploy to Pocket AIS.
2. **Panel Size, Readability & Scrolling**: Press `HOME + A` in-game (test both GBA 7-item list and GB 8-item list); confirm enlarged typography is crisp, 5 rows + scrollbar scroll smoothly with `↑↓` and `L1/R1`, and top half of screen stays unobstructed.
3. **Live Option Switching**:
   - Cycle `遮罩` (`关闭 → 自动 → 平台 PNG`): confirm bezel hot-reloads live in-game without restarting.
   - Toggle `动态反射遮罩`, `画面比例`, `掌机校色`, `GB 调色板` (on GB), `护眼滤蓝光`: confirm instant visual update at 60 FPS and persistence after relaunch.
4. **Hold-`X` Peek Hide**: Hold `X` while panel is open — confirm panel hides cleanly with bottom-right `松开 X 恢复面板` pill, and restores immediately on release.
5. **System Menu Naming**: Check Display settings show `遮罩总开关`, `平台遮罩`, and `动态反射遮罩`.

---

## Previous Round Summary (`Antigravity`, Completed on `000e869`)
- All 8 shaders, `GhostPass`, `GlowPass`, and persistence passed on Pocket AIS (`ARM / Mali-G52`, zero shader errors).
- RK3562 VRR probe saved in `docs/rk3562_vrr_report.txt` (`pll_vpll` dedicated 610 MHz → `dclk_vop` 61 MHz, MIPI-DSI Video Burst mode, `nominal_hz = 59.85 Hz`, hardware favorable for future custom Hz work).
