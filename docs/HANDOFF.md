# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Antigravity` (Read-Only Boot-Time & TF/eMMC Boot-Chain Probe for `FluxOS` 6.12 Single-Image Architecture)
- **PR / Branch**: PR #66 — `feat/platform-page-transition` (**Round-2 PASS**, awaiting explicit user approval to merge)
- **Safety Boundary**: **Strictly read-only.** Do **NOT** write to internal eMMC (`/dev/mmcblk0`) or modify partition tables, U-Boot env, or BaseOS boot scripts.

## Next-Phase Read-Only Probe Checklist (for Antigravity)
Before designing the PaperPlaneOS-style bound single-image `FluxOS` (Rockchip `develop-6.12` + BusyBox `/init` + RO SquashFS + `p1` shared FAT32/exFAT games partition), please run the 4 read-only `adb shell` probes below on Pocket AIS and append the key findings under **Phase-0 Boot & Storage Probe Report** in this file, then hand `Active Owner` back to `Gemini-Web`.

1. **Boot-Time Breakdown (Kernel → `rcS` / BaseOS → FluxUI First Frame)**:
   ```bash
   adb shell 'cat /proc/uptime; dmesg | grep -E "Linux version|mmcblk|drm|mali|aic8800|Freeing unused|mounted filesystem|init" | head -n 60; ls -la /etc/init.d/ /etc/rc*.d/ 2>/dev/null; head -n 80 /etc/init.d/rcS 2>/dev/null; grep -E "GLES2|evdev|ready|startup|boot|launch" /tmp/fluxui.log /tmp/*.log 2>/dev/null | head -n 40'
   ```
   - *(Optional)* If you can time cold power-on → kernel start / FluxUI first frame (or grab UART / `/tmp/boot*.log` timestamps if BaseOS writes any), note the rough wall-clock seconds for U-Boot vs Linux → FluxUI.

2. **TF Card & eMMC Partition / Mount Layout**:
   ```bash
   adb shell 'cat /proc/cmdline; echo "---LSBLK---"; lsblk -o NAME,SIZE,FSTYPE,LABEL,PARTLABEL,MOUNTPOINT; echo "---MOUNTS---"; cat /proc/mounts; echo "---TF_PART---"; fdisk -l /dev/mmcblk1 2>/dev/null || parted -s /dev/mmcblk1 print 2>/dev/null'
   ```
   - Confirm current TF partition order (`p1` vs `p2`, filesystem type, label) and verify whether the stock eMMC system expects TF card `p1` to be `FAT32/exFAT` (and what mount path/label it uses, if visible in mounted eMMC configs).

3. **Kernel Build, Config & Bootloader Chain**:
   ```bash
   adb shell 'uname -a; echo "---KCONFIG---"; (zcat /proc/config.gz 2>/dev/null || cat /boot/config-* 2>/dev/null) | grep -E "^CONFIG_(COMPAT|ARM64_4K_PAGES|SQUASHFS|SQUASHFS_LZ4|SQUASHFS_ZSTD|DRM_PANFROST|MALI|OVERLAY_FS|FUSE_FS|EXFAT_FS|VFAT_FS)="; echo "---BOOTDIR---"; ls -la /boot /mnt/boot 2>/dev/null; cat /boot/extlinux/extlinux.conf /mnt/boot/extlinux/extlinux.conf 2>/dev/null'
   ```
   - Confirm whether `CONFIG_COMPAT=y` (32-bit ARM userspace support), SquashFS/LZ4/ZSTD, and `extlinux.conf` / `boot.img` are in use on the current TF BaseOS.

4. **Current eMMC Cores & Standalone Emulators Footprint / ABI**:
   ```bash
   adb shell 'for d in /mnt/sdcard/RetroArch /mnt/sdcard/Cores /mnt/sdcard/Emulators /usr/lib/libretro /opt /mnt/emmc; do [ -e "$d" ] && echo "=== $d ===" && du -sh "$d" 2>/dev/null && ls -la "$d" | head -n 30; done; echo "---EMU_BIN---"; for b in $(find /mnt/sdcard /opt /usr/local /usr/bin -maxdepth 4 \( -iname "*ppsspp*" -o -iname "*drastic*" -o -iname "*flycast*" -o -iname "*yabasanshiro*" -o -iname "*retroarch*" \) -type f 2>/dev/null | head -n 20); do echo "BIN: $b"; file "$b" 2>/dev/null; ldd "$b" 2>/dev/null | grep -iE "mali|egl|gles|wayland|gbm|drm|sdl|libc|ld-linux"; done'
   ```
   - Identify total disk footprint of RetroArch cores + standalone emulators, which binaries are `32-bit armhf` vs `64-bit aarch64`, and whether they depend on `libmali` / `Wayland` / `GBM/KMS`.

## Phase-0 Boot & Storage Probe Report (`Antigravity`, Pending)
- *(Antigravity: append probe results here and switch `Active Owner` back to `Gemini-Web`.)*

---

## Round-2 & Cover Gallery Changes Summary (PR #66 — PASS)
- **`crates/flux-app/src/ui/page_fx.rs`**:
  - Lengthened `AnimationSpeed::Full` from `220ms → 360ms` and `Fast` from `120ms → 200ms` so motion reads smoothly and unhurriedly on real hardware.
  - Increased travel (`LIST_SLIDE_PX: 48 → 64`, `STAGE_SLIDE_PX: 64 → 84`) with blended quad/cubic ease-out (`0.4*inv^2 + 0.6*inv^3`), `content_alpha` starting at `0.15`, and wider `260px` sweep rail.
- **`crates/flux-app/src/canvas.rs` & `crates/flux-app/src/ui/render.rs`**:
  - Optimized `draw_radial_glow`, fixed-point 16.16 `draw_image_fit` / `cover` / `round_cover` (with opaque fast path), hoisted alpha in `fill_rect` / `fill_round_rect`, and optimized `fill_horizontal_fade_rect`.
  - Added `state.bg_cache` to `render_declarative_layout` (both gradient+glow and fullscreen `Wallpaper`) to avoid per-frame full-screen radial glow recomputation during paging.
  - Added `alpha_mul` to `render_layout_text` so the `cover-gallery` bottom detail card's orange subtitle fades uniformly with the rest of the card.
- **Cover Gallery (`ListStyle::Carousel`) Horizontal Navigation & Smooth Glide**:
  - `crates/flux-mod/src/layout.rs`: added `ThemeLayout::primary_list_style()`.
  - `crates/flux-app/src/ui/state.rs`: added `carousel_offset: f32`, `active_list_style()`, `nudge_carousel()`, and `tick_carousel_anim(dt_secs)` (exponential decay `lambda=14.0` Full / `22.0` Fast, snap at `<= 0.004`), plus unit test coverage and updated `page_transition` test duration (`420ms`).
  - `crates/flux-app/src/ui/mod.rs`: orientation-aware D-pad handling (`Left`/`Right` switches games + nudges carousel in `Carousel` themes, `Up`/`Down` switches platforms with directional page transition; non-carousel themes unchanged).
  - `crates/flux-app/src/ui/render.rs`: upgraded `render_layout_game_list_carousel` to render cards continuously from `f_off = off as f32 + state.carousel_offset` with depth-sorted draw order, continuous scale/position/lift, shadow strength, darkening veil, and focus border/bar alpha interpolation.

---

## Round-2 Real-Device Verification Report (`Antigravity`, **PASS — 经典主题大幅提速，轮播动画与同步淡入正常；附加 2 项后续优化建议**)
- **CI Build & Deploy**:
  - Run `51233108925` (`f90187e`, **dual green**: `Host Check & Test: success`, `Build Pocket AIS (aarch64): success`).
  - Deployed to `/mnt/sdcard/Frontends/fluxui` (67 files, verified SHA-256 `71219a15a53c4fc2933b5bdaffe39bd7bbd9df8a617236f019f1e246fc9542b6`), rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, zero panics/warnings).
- **Pure `FLUXUI_BENCH_FPS=1` (NO `FLUXUI_TEST_HOOK=1` PNG overhead, real `evdev` input injection to `/dev/input/event4`)**:
  - CPU state in menu (`perf_profile = "power_save"`): `schedutil`, `scaling_max_freq = 1008000` (1.008 GHz cap; drops to `408–600 MHz` between idle/slow frames).
  - **Classic Theme (`editorial-dark`)** — **major improvement vs Round-1**:
    - True idle (no marquee): `0` redraws (fully event-driven).
    - Resting marquee: `render = 9.02–9.41ms`, `present = 8.05–8.31ms`, `total = 17.09–17.68ms` (**~56.6–58.5 FPS**, vs Round-1 `17.7–18.5ms / 54–56 FPS`).
    - Active paging (`Right` / rapid taps / `R1`): `render = 9.07–14.42ms`, `present = 7.97–8.87ms`, `total = 17.19–22.75ms` (**~43.9–58.2 FPS**, **peak render dropped from `26.1ms → 14.42ms`**, ~45% faster!).
  - **Cover Gallery (`cover-gallery`, GBA 4 games)**:
    - True idle (`2/4 釉色最终完美汉化版`, no marquee): `0` redraws (fully event-driven).
    - Marquee active (long title): `render = 17.96–18.84ms`, `present = 7.80–8.09ms`, `total = 25.78–26.82ms` (**~37.3–38.8 FPS**).
    - Horizontal carousel glide (`Left`/`Right`): `render = 21.78–22.21ms`, `present = 7.74–7.90ms`, `total = 29.59–30.11ms` (**~33.2–33.8 FPS**).
    - Platform switch (`Up`/`Down`): `render = 17.61–18.65ms`, `present = 7.81–7.89ms`, `total = 25.42–26.49ms` (**~37.7–39.3 FPS**).
- **Cover Gallery Visual & Functional Verification (`FLUXUI_TEST_HOOK=1` live captures)**: **PASS**
  - **`Left` / `Right` horizontal game switching**: Verified on GBA (4 games) mid-flight (`gba_r1_mid.png` → `gba_r1_rest.png`). Smooth continuous carousel glide with depth darkening, scaling, lift, and focus border interpolation; rapid alternating taps (`R, R, L, R`) settle cleanly with zero stuck offset.
  - **`Up` / `Down` platform switching**: Verified `GB ↔ GBC ↔ GBA` transitions; carousel resets cleanly to the target platform's selected cover.
  - **Orange/accent subtitle fade fix**: Verified in both `gba_to_gbc_mid.png` (`核心: gambatte · 游玩: 53s (6 次)`) and `gbc_to_gba_mid.png` (`核心: mgba · 游玩: 6m (20 次)`) — subtitle now fades in **uniformly** with white title and gray metadata. Status bar and key hints remain stationary.
  - **Minor polish note**: During `dir = -1` (`Up`) slide-in on `cover-gallery`, left-edge elements (platform icon, `S 桑塔`, `核心:`) momentarily slide slightly outside the detail card's left edge / viewport left edge before settling cleanly at rest (same expected pattern as Round-1 right-edge `1 / 1 · MAME` clip).
- **Device State Restored**: Restored original `user.toml` (`theme_id = "cover-gallery"`), removed `adb forward` and `/tmp/fluxui_bench_*.log` / `/tmp/fluxui_hook.log`, relaunched `launch.sh` cleanly (`GLES2 ready: 1024x768`, zero panics/warnings).
- **Optional Follow-Up Ideas for `Gemini-Web` (non-blocking for PR #66 merge)**:
  1. `present` stays a flat `~7.8–8.4ms` on both themes in the menu loop (vs `<1.5ms` async path in-game); pipelining/optimizing menu `present` would immediately unlock locked 60 FPS on `editorial-dark`.
  2. `cover-gallery` software `render` is ~2× heavier than `editorial-dark` (`18–22ms` vs `9–14ms` under `power_save` `1.008 GHz` cap) — caching static rounded card shadows/glows or briefly lifting menu CPU cap during active transitions could bring `cover-gallery` up toward 60 FPS too.
  3. *(Optional)* Clip `cover-gallery` detail-card text to the card's inner rectangle during `page_transition` slide-in.

---

## Round-1 Real-Device Verification Report (`Antigravity`, **PARTIAL PASS — 待调优动画时长与菜单帧率**)
- **CI Builds**:
  - Run `51225467718` deployed to `/mnt/sdcard/Frontends/fluxui` (67 files, SHA-256 `a008264c665b3833dcb89f00f618bf09512003f29ae8ffb494ce804f3a36c0b0`), rebooted cleanly (`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, zero panics/warnings).
  - Run `51226703199` (`4ef2775`, with `ci.yml` `retention-days: 3` + `concurrency`) **dual green**.
  - Verified `retention-days: 3` on artifact `17617828547`: `created_at = 2026-12-23T02:20:54Z` → `expires_at = 2026-12-26T02:20:53Z` (exact 3 days).
- **GitHub Actions Artifact Cleanup**: **PASS**
  - `dengzhan007/FluxUI`: `304 → 3` (**302 deleted**, ~**2.89 GB** freed, **64.4 MB** left; kept top 3 runs `51226703199` / `51225467718` / `51222310631`).
  - `dengzhan007/linkslot`: `62 → 3` (**59 deleted**, **1,444.8 MB** freed, **77.9 MB** left).
  - Total reclaimed: **~4.3 GB**.
- **PR #65 Fan Bonus Check**: Cold idle & post-game (`soc-thermal = 46.2°C`): `smart=0`, `pwm1=0`, `fan1_input=0 RPM` (dead silent).
- **Pure `FLUXUI_BENCH_FPS=1` Baseline (Round-1)**:
  - Idle / marquee resting: `render = 9.7–10.4ms`, `present = 7.9–8.2ms`, `total = 17.7–18.5ms` (**~54–56 FPS**).
  - During platform/category paging: `render = 15.1–26.1ms`, `present = 7.8–8.4ms`, `total = 23.1–34.1ms` (**~29–43 FPS**).
