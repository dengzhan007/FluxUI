# FluxUI ↔ Antigravity Handoff

- **Active Owner**: `Gemini-Web` (Review Round-3 Verification Report & Decide Next Step / PR #66 Merge)
- **PR / Branch**: PR #66 — `feat/platform-page-transition` (**Round-3 目标：全场景锁 60 FPS / `total <= 16.67ms`，待实机达标并获用户明确确认后再合并**)
- **Safety Boundary**: **Strictly no writes to internal eMMC (`/dev/mmcblk0`), no direct push to `main`, and no merging PR #66 without explicit user approval.**

## PR #66 Round-3 Implementation & Real-Device Verification Checklist (for Antigravity)

Round-2 功能与视觉已通过，但 `FLUXUI_BENCH_FPS=1` 实测仍未达到全场景满帧（`editorial-dark` 翻页 `17.19–22.75ms`，`cover-gallery` 轮播 `29.59–30.11ms`）。代码排查已定位 3 处直接瓶颈，请在 `feat/platform-page-transition` 上依次落地以下 3 项改动并完成纯帧率实机验证：

### Part A — 3 项源码精准优化

1. **`crates/flux-app/src/ui/render.rs` — 消除每帧全图 `Vec<u32>` 深拷贝与热路径开销**
   - **零拷贝封面/图标引用**：`draw_cover_card_content`、`render_layout_media_stage`、`render_layout_platform_icon` 当前对 `state.get_cover(p)` / 平台图标调用了 `.cloned()`，导致轮播每帧深拷贝 4–7 张完整 `DecodedImage`（`Vec<u32>`）。改为与 `editorial-dark` 相同的零拷贝裸指针模式（绘制期间 `state` 不发生变更，安全）：
     ```rust
     let cover_ptr = game
         .cover_path
         .as_ref()
         .and_then(|p| state.get_cover(p))
         .map(|img| img as *const DecodedImage);
     if let Some(ptr) = cover_ptr {
         let img = unsafe { &*ptr };
         // 直接绘制，避免每帧 Vec<u32> clone
     }
     ```
     （`render_layout_media_stage` 与 `render_layout_platform_icon` 同步去除 `.cloned()`。）
   - **卡片底色走不透明快路径**：在 `draw_cover_card_content` 中，将卡片背景填充从半透明 `with_alpha(pal.card_bg, if selected { 246 } else { 220 })` 改为完全不透明 `with_alpha(pal.card_bg, 255)`，命中 `canvas.rs` 零混合快路径（未选中卡片随后已由 `veil_alpha` 压暗）。
   - **限制远端卡片多环阴影**：在 `render_layout_game_list_carousel` 中，将高开销的多环 `canvas.draw_drop_shadow(...)` 限制为仅在 `abs_d < 1.5`（当前焦点卡 + 左右紧邻卡）时绘制，远端卡片跳过。
   - *（可选顺手打磨）*：在 `cover-gallery` `page_transition` `dir = -1` 滑入期间，将底部详情卡文字裁剪到详情卡内矩形区域，避免左边缘短暂溢出。

2. **`crates/flux-app/src/sdl2/gles2.rs` — UI 纹理双缓冲（Ping-Pong）消除 Mali-G52 上传停顿**
   - 当前 `Gles2Pipeline` 每帧通过 `glTexSubImage2D` 向**单个** `self.tex_id: c_uint` 上传 `1024×768` RGBA（3 MB），在上一帧 GPU 仍在采样该纹理时触发驱动管线停顿/隐式拷贝（实测菜单 `present ≈ 8ms`）。
   - 将 `tex_id: c_uint` 替换为 `tex_ids: [c_uint; 2]` + `tex_idx: std::cell::Cell<usize>`：
     - `Gles2Pipeline::new` 分配 6 个纹理（原 5 个 + 1 个），对 `tex_ids[0]` 与 `tex_ids[1]` 均完成 `GL_LINEAR` / `GL_CLAMP_TO_EDGE` 与 `glTexImage2D(..., width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL)` 初始化。
     - `draw_argb` 每次交替选用 `tex_ids[idx]` 并翻转 `tex_idx`（`idx ^ 1`）执行 `glTexSubImage2D` 与绘制。
     - `Drop` 中一并释放两个 UI 纹理及其他 4 个纹理。
   - **注意**：**务必保留 `glClear(GL_COLOR_BUFFER_BIT)`**（Mali TBDR 架构必需的 tile 丢弃提示，移除会导致回读 RAM 反向变慢）。

3. **`crates/flux-app/src/ui/hwctrl.rs` + `crates/flux-app/src/ui/mod.rs` — 仅动画期间短时升频 `PerfContext::MenuAnim`**
   - 当前 `PerfContext::Menu` 会将 `Balanced` 降为 `PowerSave`（CPU `408–1008 MHz` / GPU `300–400 MHz`），导致菜单动效算力受限。
   - 在 `hwctrl.rs` 新增 `PerfContext::MenuAnim`：将 `Balanced` / `PowerSave` / `Performance` 映射为 `PerfProfile::Performance`（CPU `1008–1800 MHz` / GPU `500–800 MHz`），`Max` 保持 `PerfProfile::Max`；补充对应单元测试。
   - 在 `ui/mod.rs` 菜单主循环中维护 `menu_anim_boosted: bool` 与 `menu_anim_hold_until: Option<Instant>`：
     - 当 `animating` 为 `true` 时，应用 `PerfContext::MenuAnim`（`LAST_APPLIED_STATE` 自动去重，无冗余 sysfs 写入），并将 `menu_anim_hold_until` 刷新为 `Some(now + Duration::from_millis(350))`。
     - 当 `!animating` 且超过 350ms 冷却时间后，立即切回 `PerfContext::Menu`（`PowerSave`）并清空状态。
     - 在休眠/唤醒、启动/退出游戏、热重载路径中重置 `menu_anim_boosted = false; menu_anim_hold_until = None`。

### Part B — 编译、测试、部署与实机验收清单

1. **本地单测与 CI 双绿**：运行 `cargo test`（确保原有测试 + 新增 `PerfContext::MenuAnim` 单测全绿），推送至 `feat/platform-page-transition`，确认 GitHub Actions `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿。
2. **部署实机**：将 CI 产出的 `aarch64` 构建部署到 Pocket AIS `/mnt/sdcard/Frontends/fluxui`，确认冷启正常（`GLES2 ready: 1024x768`，零 panic/warning）。
3. **纯 `FLUXUI_BENCH_FPS=1` 全场景压测（禁开 `FLUXUI_TEST_HOOK=1`）**：
   - **`editorial-dark`**：纯静止（`0` 重绘）、跑马灯静止、平台/分类翻页（`Right` / 连续快按 / `R1`）。
   - **`cover-gallery`**：纯静止（`0` 重绘）、跑马灯静止、水平封面轮播滑动（`Left`/`Right` + 连续交替快按）、垂直切平台（`Up`/`Down`）。
   - **验收门槛**：上述全部活跃动效场景达到锁 60 FPS（**`total <= 16.67ms`**），纯静止保持 **`0` 重绘**。
4. **空闲回落 `PowerSave` 验证**：动效停止约 `0.5–1.0s` 后执行单行命令确认频点已自动回落：
   ```bash
   adb shell 'cat /sys/devices/system/cpu/cpufreq/policy0/scaling_max_freq; cat /sys/class/devfreq/*/max_freq 2>/dev/null'
   ```
   确认 CPU `scaling_max_freq` 回到 `1008000`、GPU `max_freq` 回到 `400000000`。
5. **恢复设备与回填报告**：恢复原始 `user.toml`，清理 `/tmp/fluxui_bench_*.log`，干净重启 `launch.sh`；在下方追加 **Round-3 Real-Device Verification Report**（含各场景 `render` / `present` / `total` ms 区间、FPS 与空闲频点回落实测），然后将 `Active Owner` 交回 `Gemini-Web`。

---

## Round-3 Real-Device Verification Report (`Antigravity`, **MAJOR GAIN — 经典主题常规场景锁 60 FPS，轮播暴涨 +15~18 FPS；长标题跑马灯会持续保持 `MenuAnim` 频点，距全场景 `<=16.67ms` 仅差 `0.2–4.1ms`**)
- **Commit / CI / Deploy**:
  - Commit `861f1b3`（3 项源码改动严格按 spec 落地：`crates/flux-app/src/ui/render.rs`、`crates/flux-app/src/sdl2/gles2.rs`、`crates/flux-app/src/ui/hwctrl.rs`、`crates/flux-app/src/ui/mod.rs`）。
  - CI Run `51237691906`：**双绿**（`Host Check & Test: success`, **251 passed / 0 failed / 零 Rust 警告**；`Build Pocket AIS (aarch64): success`）。
  - 部署至 `/mnt/sdcard/Frontends/fluxui`（67 files, SHA-256 `fb6ffe17257f58c274242a2c2ea403a075aebdb8867a90fea3181dfcbb90bae4`），冷启动正常（`ARM / Mali-G52`, `GLES2 ready: 1024x768`, `evdev=3`, 零 panic/warning）。
- **Pure `FLUXUI_BENCH_FPS=1` 实测对比（无 `FLUXUI_TEST_HOOK=1` 开销，实机 `evdev` 注入 `/dev/input/event4`）**：
  - `present` 由 Round-2 的 **`~7.8–8.4ms` 降至 `5.62–5.94ms`**（UI 双缓冲 Ping-Pong 纹理稳定省下 **`~2.2ms`** / ~28%）。
  - **`editorial-dark`**：
    - 纯静止（短标题无跑马灯）：**`0` 重绘**，自动回落 `PowerSave`（CPU `1008000` / GPU `400000000`）✅
    - 跑马灯静止：`render = 8.07–8.65ms`, `present = 5.65–5.85ms`, **`total = 13.79–14.50ms` (~69.0–72.5 FPS)**（vs Round-2 `17.09–17.68ms`）✅ **锁 60 达标**
    - 常规/慢翻页（`Right`/`Left`, 420ms）：`render = 9.20–9.66ms`, `present = 5.75–6.54ms`, **`total = 15.09–16.19ms` (~61.8–66.3 FPS)** ✅ **锁 60 达标**
    - 高频连按翻页（`R/L/R1/L1`, 200ms）：`render = 11.09–11.88ms`, `present = 5.68–6.83ms`, **`total = 16.90–18.42ms` (~54.3–59.2 FPS)**（距 `16.67ms` 差 `0.23–1.75ms`）
  - **`cover-gallery`（GBA 4 款）**：
    - 纯静止（短标题无跑马灯）：**`0` 重绘**，自动回落 `PowerSave`（CPU `1008000` / GPU `400000000`）✅
    - 跑马灯静止：`render = 12.98–13.05ms`, `present = 5.76–5.86ms`, **`total = 18.78–18.91ms` (~52.9–53.3 FPS)**（vs Round-2 `25.78–26.82ms`, **+15 FPS**；距 `16.67ms` 差 `2.1–2.2ms`）
    - 水平封面轮播（`Left`/`Right` 连续交替快按）：`render = 14.37–15.02ms`, `present = 5.72–5.81ms`, **`total = 20.09–20.79ms` (~48.1–49.8 FPS)**（vs Round-2 `29.59–30.11ms`, **+15 FPS**；距 `16.67ms` 差 `3.4–4.1ms`）
    - 垂直切平台（`Up`/`Down`, 420ms）：`render = 11.28–12.64ms`, `present = 5.62–5.94ms`, **`total = 16.94–18.40ms` (~54.4–59.0 FPS)**（vs Round-2 `25.42–26.49ms`, **+18 FPS**；距 `16.67ms` 差 `0.3–1.7ms`）
- **空闲频点回落实测（`MenuAnim` 升频与 350ms 冷却）**：
  - 短标题静止（无跑马灯）：动画结束后实测 **`1008000` / `400000000`** ✅
  - 动画进行中（水平轮播/翻页）：实测 **`1800000` / `800000000`** ✅
  - **发现 1 项功耗细节（建议修）**：当前 `animating` 包含 `marquee_active`，导致停在**长标题游戏**（跑马灯常亮）时 CPU/GPU 会一直保持 `1800000 / 800000000` 无法回落 `PowerSave`（建议后续将 `MenuAnim` 触发条件收窄为仅 `page_transition` / `carousel_offset` / `cursor_y_anim` / `cover_fade` 交互过渡动画，或对纯跑马灯降回 `Balanced` / `PowerSave`）。
- **最后 2–4ms 冲刺建议（供 `Gemini-Web` 拍板 Round-4 或先合并 PR #66）**：
  1. **`editorial-dark` 高频翻页（差 `0.2–1.8ms`）**：疑似连续跨平台切换时 `bg_cache` 频繁因 `target_accent` 变化重建（`draw_radial_glow`）。改为小尺寸 `HashMap<(theme_idx, target_accent, wp_ver, wp_dim), Vec<u32>>` LRU 缓存（例如 4–6 槽，约 12–18MB RAM）或直接给背景光晕预渲染小图可消除尖峰。
  2. **`cover-gallery` 渲染（差 `2.1–4.1ms`）**：每帧仍对 5–7 张封面图做软件缩放 + 圆角裁剪 + 半透明遮罩（`draw_image_round_cover`）；若按固定尺寸（或 `scale` 桶）缓存预缩放后的封面图 / 降低远端卡 `veil_alpha` 混合范围，或直接将 `present` 改为后台纹理上传/异步 `Swap`，即可在 `cover-gallery` 也稳锁 60 FPS。
- **设备状态已恢复**：已还原原始 `user.toml`（`theme_id = "cover-gallery"`, `last_platform_id = "gba"`, `perf_profile = "power_save"`），清理 `/tmp/user.toml.bak`、`/tmp/bench_key.sh`、`/tmp/fluxui_bench_*.log`，干净重启 `launch.sh`（`GLES2 ready: 1024x768`, 零 panic/warning）。

---

## Phase-0 Boot & Storage Probe Report (`Antigravity`, **DONE — 全程严格只读，未写入 `/dev/mmcblk0` 或修改任何分区/引导**)

### 1. 启动耗时拆解（Boot-Time Breakdown）
- **实机历史启动统计**（来自 `/mnt/sdcard/baseos-boot.log` 连续 13 次启动记录及 `/run/boot-clock-handoff` = `0.89 1.221 0.899 2.119`）：
  - **Linux 之前（BootROM → DDR → BL31/BL32 → U-Boot）**：稳态 **`1.22 s`**（偶发 `1.31 s`；cmdline `baseos.uboot_ts=0,51,83,171,177,557,567,616,623`、`baseos.uboot_abs_bi=449`、`baseos.uboot_kdtb_ts=39,12`）
  - **Linux 内核 → FluxUI 首帧**：稳态 **`0.87–0.97 s`**（多数 **`0.89–0.90 s`**，偶发 `1.56 s`）
  - **总冷启动时间（上电 → FluxUI 菜单可操作）**：稳态 **`2.09–2.19 s`**（当前本次开机为 `2.119 s`）
- **Kernel `dmesg` 关键里程碑**（注意 dmesg 时间戳含约 `1.085 s` 偏移）：
  - `1.085 s`：`Linux version 5.10.226` 启动
  - `1.380–1.395 s`：`mali ff320000.gpu`（DDK `g25p0-00eac0`, arch `7.4.0 r1p0`）+ `rockchip-vop2`（`1024x768p60`）+ `fb0` 就绪
  - `1.564 s`：`wlan_platdata_parse_dt: wifi_chip_type = aic8800D80`
  - `1.615 s` / `1.716 s`：`mmcblk0`（3.69 GiB eMMC）/ `mmcblk1`（14.5 GiB TF）识别完毕
  - `1.814 s`：根文件系统 `mmcblk1p2`（ext4 无日志，rw）挂载完成
  - `1.845 s`：`/sbin/init` 启动（`/init -> /bin/busybox init`）
  - `1.885 s` → `1.966 s`：`/etc/init.d/rcS` **仅耗时 `81 ms`**（挂载 `/usr/lib` squashfs、启动 `baseos-udevd`/`baseos-ledd`、挂载 `/data` ro 与 `/mnt/sdcard`、加载配置后立即拉起前端）
  - `2.002 s`：`boot-selector-held keys=L1,R1 src=gpio-fast`
  - **首帧后异步延迟项**：LZ4 ZRAM（512MB）、`aic8800` Wi-Fi（`2.55 s` 出现 `Unknown symbol consume_skb / kmem_cache_alloc_trace` 报错但最终 `4.14–5.26 s` 加载固件、`8.84 s` `wlan0` 连通）、`usb adb (ewdbd)`（`2.87 s`）。
  - **观察到的小警告**：
    - `FAT-fs (mmcblk1p4): Volume was not properly unmounted`（需注意断电/强制退出保护与 fsck 策略）
    - `frontend path map could not be applied for fluxui--pocket-ais`（`baseos-boot.log` 每次启动均提示）
- **`/tmp/fluxui.log`**：仅记录 `FluxUI GLES2 ready: 1024x768 (canvas 1024x768), evdev=3, sdl_joy=0` 与离线 SNTP 跳过信息，无启动耗时打点。
- **内存基线**：`MemTotal: 2027776 kB`（~2 GiB），`MemAvailable: 1877484 kB`。

### 2. TF 卡与 eMMC 分区 / 挂载布局
- **当前运行 TF 卡（`/dev/mmcblk1`，GPT，`30,375,936` 扇区 / `14.5 GiB`）**：
  - `p1` (`boot`)：扇区 `32768–294911`（**128 MiB**），未运行时挂载（`/etc/fstab` 注释为 `vfat ro`, `BASEOS_BOOT`, 含 `Image` + `rk3562-ais.dtb` + `extlinux`）
  - `p2` (`rootfs`, active A 槽)：扇区 `294912–819199`（**256 MiB**），ext4 **无日志**，`rw,relatime` 挂在 `/`（已用 `107.4M / 239.7M`, 48%）
  - *(预留间隙 — inactive B 槽)*：扇区 `819200–1343487`（**256 MiB**）
  - `p3` (`userdata`)：扇区 `1343488–1867775`（**256 MiB**），ext4，`/data`（rcS 初始 ro，首帧后 remount rw；已用 `1.3M / 223.7M`）
  - `p4` (`BASEOS-AIS`)：扇区 `1867776–30375932`（**13.59 GiB**），**实测为 `vfat`（FAT32），并非 `/etc/fstab` 注释所写的 `exfat`**；挂在 `/mnt/sdcard`（已用 `4.2G / 13.6G`, 31%，`codepage=936,iocharset=utf8,shortname=mixed,utf8`）
  - `/mnt/sdcard` 顶层目录：`.baseos`, `Bezels`, `Bios`, `Cheats`, `Config`, `Fonts`, `Frontends`, `Games`, `Mods`, `Overlays`, `Roms`, `Saves`, `Shaders`, `Wallpapers`, `backup-uboot-pr16`, `baseos-boot.log`, `fluxui`
- **内置 eMMC（`/dev/mmcblk0`，GPT，`7,733,248` 扇区 / `3.69 GiB`，只读未改动）**：
  - `p1` (`uboot`): `4 MiB`（`16384–24575`）
  - `p2` (`trust`): `4 MiB`（`24576–32767`）
  - `p3` (`aisos`): `2048 MiB`（`32768–4227071`），`vfat` 只读挂于 `/run/emmc-boot`（已用 `1.9G / 2.0G`, 93%）；含 `KERNEL`（37.5M）、`SYSTEM`（1.8G SquashFS）、`extlinux/extlinux.conf`、`device_trees/rk3562-ro520c-lp3x-v10-linux.dtb`（148KB）、`boot.mp4`（9.8M）、`logo.bmp`（2.3M）、`os-release`（`AisOS 1-9d1f78-20261205`, ROCKNIX `RK3562_RG43APRO_RGBox`）
  - `p4` (`STORAGE`): `1280 MiB`（`4227072–6848511`），`ext4`
  - `p5` (`rnroms`): `431 MiB`（`6848512–7733214`），`ext4`
- **关键结论 — 原厂 eMMC（AisOS / ROCKNIX）并不写死 TF 卡 `p1`**：
  - `/run/emmc-sys/usr/bin/automount` 规则：优先匹配 `LABEL="AISROMS"`；否则遍历所有 `mmcblk[0-9]` / `sd[a-z]` / `nvme[0-9]` 的 `ext4|btrfs|fat|ntfs` 分区（按 `sort -r` **倒序优先最大分区号**），跳过总容量 `<= 8 GiB` 的设备与带 `boot0` 的 eMMC。
  - 因此 **`FluxOS` 把 `p1` 设为 FAT32/exFAT 共享游戏分区在原厂 eMMC 上完全兼容**（且 Windows 插卡直读友好）；若希望在多分区卡上被原厂系统绝对优先选中，可设为 `LABEL="AISROMS"`（或确保只有一个大于 8GB 的数据分区）。
- **备注**：设备无 `lsblk`、`file`、`ldd`、`readelf`、`blkid`；本次通过 `/proc/mounts`、`fdisk -l`、`/sys/class/block`、`od` 与 `strings` 完成只读探测。

### 3. 内核配置与引导链
- **运行内核**：`Linux pocket-ais 5.10.226 #1 SMP Tue Dec 22 05:17:20 UTC 2026 aarch64`（BaseOS TF 自带，GCC 13.3.0 构建）
- **关键 Kconfig 实测**：
  - `CONFIG_ARM64_4K_PAGES=y`
  - `CONFIG_COMPAT=y`（含 `CONFIG_COMPAT_BINFMT_ELF=y`、`CONFIG_COMPAT_32BIT_TIME=y` — **32 位 ARM 用户态已开启**）
  - `CONFIG_SQUASHFS=y`、`CONFIG_SQUASHFS_ZLIB=y`、`CONFIG_SQUASHFS_LZ4=y`、`CONFIG_SQUASHFS_LZO=y`、`CONFIG_SQUASHFS_XZ=y`（**未启用 `SQUASHFS_ZSTD`**，但内核已编入 `CONFIG_ZSTD_COMPRESS=y`/`DECOMPRESS=y`）
  - `CONFIG_OVERLAY_FS=y`、`CONFIG_FUSE_FS=y`、`CONFIG_VFAT_FS=y`、`CONFIG_EXFAT_FS=y`（utf8）
  - `CONFIG_MALI_BIFROST=y`（`PLATFORM_NAME="rk"`；**未启用 `CONFIG_DRM_PANFROST`**）
  - `CONFIG_BLK_DEV_INITRD=y`
- **当前 BaseOS `libmali`**：`/usr/lib/aarch64-linux-gnu/libmali-bifrost-g52-g29p1.so`（`57.1M`，`/usr/lib` 来自 `/usr/share/baseos/usr-lib.sqfs` `68.7M` LZ4 SquashFS，解压占用 `179.9M`）；`/dev/dri/card0`, `/dev/dri/renderD128`, `/dev/mali0` 均就绪。
- **当前引导方式**：
  - **TF BaseOS**：U-Boot（`uboot-698ce1a-di-12/21/2026`，支持 `baseos.uboot_gpio` 与快速充电参数）→ `extlinux` 加载 TF `p1`（`BASEOS_BOOT`）→ `root=PARTUUID=614e0000-0000 rootfstype=ext4 ro rootwait ... console=ttyFIQ0`（`/mnt/boot` 运行时为空目录）。
  - **eMMC AisOS**（`/run/emmc-boot/extlinux/extlinux.conf`）：
    ```
    LABEL AisOS
      LINUX /KERNEL
      FDT /device_trees/rk3562-ro520c-lp3x-v10-linux.dtb
      APPEND boot=LABEL=AISROCK disk=LABEL=STORAGE quiet nopkmute console=ttyFIQ0,1500000 init=/init
    ```

### 4. eMMC 核心与独立模拟器体积、ABI 与图形依赖
- **eMMC `SYSTEM` SquashFS 总体积**：**`1.8G`**（`1,940,615,168` bytes）
- **解压后主要目录体积**（`/run/emmc-sys`）：
  - `/usr/lib`：**`2.3G`**（其中 `/usr/lib/libretro` = **`1.1G` / 119 个 64 位 `.so`**；Top 6 大核心 `mame 372M` + `mame2015 116M` + `scummvm 105M` + `fbneo 81M` + `mame2010 66M` + `fbalpha2019 44M` ≈ **`784 MB`**，其余 ~113 个核心约 `~316 MB`）
  - `/usr/lib32`：**`228.8M`**（含 32 位 `libmali.so.1.9.0` `38.1M`；`/usr/lib32/libretro` 仅 **`5.3M` / 3 个 `.so`**：`desmume 2.9M`, `gpsp 673K`, `pcsx_rearmed 1.3M`）
  - `/usr/share`：**`924.9M`**（含 `retroarch` `2.8M`）
  - `/usr/bin`：**`806.6M`**（含非模拟器大件如 `rclone 57M`, `syncthing 21M`, `box64 13.5M` 等）
  - `/usr/config`：**`292.5M`**（含 `drastic` 目录 **`69.6M`**）
  - `/usr/local`：**`13.6M`**（含 `mupen64plus` 插件 `8M`）
- **关键二进制 ABI 与依赖（`od` ELF 头 + `strings` 检索 `.so`）**：
  - **全部核心/主力独立模拟器均为 64 位 `aarch64` (`ELF64, machine=183`)**：
    - `retroarch`（15.7M, **aarch64**）：`libEGL`, `libGL`, `libGLESv2/v3`, `libSDL2-2.0`, `libdrm`, `libgbm`, `libwayland-{client,cursor,egl}`, `libvulkan`, `libasound`, `libpulse`, `libpipewire-0.3`
    - `ppsspp`（17.5M, **aarch64**）：`libEGL`, `libGLESv2`, `libSDL2-2.0`, `libSDL2_ttf-2.0`, `libvulkan`
    - `flycast`（28.5M, **aarch64**）：`libEGL`, `libGL`, `libGLESv1/v2`, `libdrm`, `libgbm`, `libwayland-{client,cursor,egl}`, `libvulkan`, `libasound`, `libpulse`, `libpipewire-0.3`, `libcurl`
    - `yabasanshiro`（3.7M, **aarch64**）：`libGLESv2`, `libSDL2-2.0`
    - `mupen64plus`（82.5K + 8M plugins, **aarch64**）：`libSDL2-2.0`
    - `drastic`（1.3M, 位于 `/usr/config/drastic/drastic`, **aarch64**）：`libSDL2-2.0`, `libasound`
    - `duckstation-sa`（32.5M, **aarch64**）：头部特征 `static`（疑似静态链接或打包，未匹配到动态 `.so` 字符串）
  - **唯一 32 位 `armhf` (`ELF32, machine=40`) 资产**：`retroarch32`（14.5M）与 3 个 lib32 核心（`desmume`, `gpsp`, `pcsx_rearmed`, 5.3M）—— 这些在 `libretro` 64 位侧大多已有替代，**`FluxOS` 6.12 可考虑纯 64 位轻量化镜像（省 ~243 MB）**，除非明确需要 `pcsx_rearmed` 32 位动态重编译性能。
- **eMMC 图形栈关键提醒**：
  - eMMC AisOS 使用的是 **`libmali-bifrost-g52-g24p0-wayland-gbm.so`（53.7M）+ `libwayland-*-0.23.1` + `libgbm.so.1`**（与 BaseOS `g29p1` DDK 版本不同，且 BaseOS 当前内核 DDK 为 `g25p0`）。**切至 `develop-6.12` 时需重点验证 Panfrost/Panthor vs 匹配内核版本的 `libmali` 驱动路线**。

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
