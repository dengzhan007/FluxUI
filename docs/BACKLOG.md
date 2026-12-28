# FluxUI 需求清单 (`docs/BACKLOG.md`)

记录已确认但暂未排入当前迭代的功能想法与后续里程碑。

> 状态核对日期：2026-12-28（M1–M19 已全部落地并完成 Pocket AIS 实机验收，底座仓库 **`dengzhan007/FluxOS`** 与前端仓库 **`dengzhan007/FluxUI`** 双仓协同构建）。

## 待办 / 剩余清理与可选优化

- [ ] **清理旧多前端打包外壳 `packaging/baseos/`**：确认 `FluxOS` CI 不再依赖 `baseos-frontend.conf` / `profiles/pocket-ais.conf` / `launch.sh` 后，从 `FluxUI` 退役或精简为单系统打包目录。
- [ ] *（可选优化）* **Sega CD 开机动画 `max_present_ms` 细化**：Run #314 实测 `segacd` 冷启动 `recv_ms` 已压至 `13–14 ms`、`59.8–59.9 FPS`，仅偶发 2–3 帧 `max_present_ms=23–28 ms`；后续有空可排查 `306×216` 宽度纹理上传对齐余量。

## 已完成 / M19 单系统融合、存档保护与冷启动 Wave 2–4（已合入 `main` @ `977ab47b`）

- [x] **单系统直启、品牌统一与硬件控制吸收**（PR #119 / #120 / #121 / #131–#134，Run #330 / #335 / #401 实机验收 PASS）：补齐霍尔线性扳机实时轴值测试与「转数字扳机」开关、eMMC 只读桥接状态展示、`FluxOS` 品牌与 SMB/Web 命名统一，以及 `FLUX_DRM_HANDOFF_MODE=skip1` 无黑闪 `fb0` bootlogo 平滑淡入（3/3 PASS）。
- [x] **配合 FluxOS P2 实时刷新率控制**（PR #123）：对接 `/sys/kernel/baseos_panel/` ABI，支持按 `core.fps()` / 平台与区域自动切换面板刷新率、读取 `/data/baseos/panel-refresh.conf` 安全范围与设置项开关，退出游戏/休眠/关机时恢复出厂 `59.85 Hz`。
- [x] **局内存档哈希保护（不依赖系统时钟）**（PR #135 / `48e06bf3`）：内置 IEEE 802.3 CRC32 与 `.guard.json` 旁路校验，外部更新 `.srm` 后自动跳过旧 `.resume.state` 并弹 Toast 提示。
- [x] **Pocket AIS 冷启动 Wave 2–4 极致压榨**（PR #136 / #137 / #138 / `977ab47b`，实机验收 PASS）：GLES2 crossfade 优化 + `160ms` 淡入 + handoff `fb0` 预上传（`upload_ms` `291ms → 2ms`）+ `state_thread` 提前并行 + `scanner.rs` 单遍 `GamesRootIndex`/`ImgsCoverIndex`/`d_type` 索引，将 `FluxUI total` 由 `2016ms` 降至 **`1334–1338ms`（`-33.8%`）**，`state` 主线程等待降至 **`2ms`**。

## 已完成 / P0 性能与显示进阶项（M11）

- [x] **屏幕缩放设置持久化 + 「优先点对点，否则保持比例」智能默认策略**：
  - 背景：当前暂停菜单切换的屏幕缩放模式（`AspectMode`）仅存于单局会话内存，退出游戏后无法保存，每次进游戏都重置为 `AspectFit`。
  - 目标：在 `UserPrefs` 中持久化全局与分平台屏幕缩放设置，新增并默认启用 **智能点对点（`SmartInteger`）** 策略——在 1024×768 屏幕上优先采用整数点对点缩放；若该游戏/平台整数缩放后无法合理铺展（例如 `384×224` 街机无法 3×、或整数倍过小/动态分辨率频繁切换），自动回落为 `AspectFit`（保持比例全屏），同时保留手动切换 `整数缩放 / 保持比例 / 满屏` 并持久保存。
- [x] **修复现有 GLES2 滤镜着色器显示异常（LCD 点阵 / 扫描线等）**：
  - 背景：Pocket AIS 真机实测反馈当前内置的 `LcdGrid`（点阵）、`Scanline`（扫描线）等 GLES2 着色器效果不正常。
  - 目标：逐一排查 `crates/flux-app/src/sdl2/gles2.rs` 中片元着色器的 `u_src_size` / 纹理坐标映射、整数/非整数倍下的网格对齐与摩尔纹、以及衰减系数，修正视觉效果并与后续进阶着色器对齐。
- [x] **CPU 动态读取 OPP 频点表与甜点定频 / 保底频模式（借鉴 H700 固定频率方案）**：
  - 背景：当前 `hwctrl.rs` 仅切换内核 `scaling_governor`（`powersave` / `schedutil` / `performance`），虽然跨内核安全、无需硬编码频点，但 `schedutil` 在复杂场景瞬时负载突增时存在升频滞后与帧时间微抖动，且缺少针对各平台的中间“甜点频率”档位。
  - 目标：动态读取 `/sys/devices/system/cpu/cpufreq/policy*/scaling_available_frequencies`，支持按合法 OPP 频点设置甜点定频或保底最低频（`scaling_min_freq` / `scaling_max_freq` 或 `userspace` + `scaling_setspeed`），兼顾稳帧、低发热与续航。
- [x] **Mali-G52 GPU `devfreq` 调频联动**：
  - 背景：当前性能模式仅控制 CPU `cpufreq`，未触碰 `/sys/class/devfreq/*gpu*`（默认内核 `simple_ondemand`）。2D 轻量着色器下影响极小，但运行 3D 平台（PSP / DC / SS / N64 / PS1 高倍内部分辨率）或后续重型多 Pass 着色器时，GPU 动态降频容易引入帧时间波动。
  - 目标：在 `hwctrl.rs` 探测并纳入 Mali-G52 GPU `devfreq` governor（及可选最低频保底），与 `PowerSave` / `Balanced` / `Performance` 及快进/3D 平台上下文自动联动。
- [x] **全平台实测基线与分平台默认性能档位表**：
  - 目标：基于 Pocket AIS 真机压测结果，内置合理的分平台默认性能档位表，用户仍可在设置或 Web 端按平台覆盖。
- [x] **动态环境光反射边框（Mega Bezel 风格）与进阶 GLES2 着色器**：
  - 背景：当前直启管线已支持 4 档 GPU 滤镜与静态 Alpha PNG Bezel 遮罩。
  - 目标：在异步 GLES2 渲染线程中补充边缘采样实时反光遮罩（模拟屏幕光晕映在边框上的反射效果）及可选 CRT 曲率/辉光着色器，并结合 GPU `devfreq` 保持 60 FPS 稳帧。
- [x] **直启核心（`flux-libretro`）`.zip` ROM 自动解压支持**：
  - 背景：当前卡带/掌机 `.zip` ROM 在 `flux-libretro` 直启中未做解压，会触发回退到外置 RetroArch（街机核心 `fbneo`/`mame` 原生读取 `.zip` 不受影响）。
  - 目标：复用 workspace 已有纯 Rust `zip`（`deflate`）依赖，在 `crates/flux-libretro/src/core.rs` 按 libretro 标准检查 `!sys_info.block_extract`：遇到 `.zip` 时按 `valid_extensions` 匹配首个 ROM，`need_fullpath == false` 直接内存解压传给 `retro_load_game`，`need_fullpath == true` 解压至 `/tmp/fluxui_rom_cache/` 并在 `Drop` 时自动清理（同时确保 SRAM/即时存档仍按原始 `.zip` 文件名关联）。

## 已完成 / P1 平台扩展与体验项

- [x] **按需扩展 eMMC 已预装的更多平台目录（超出当前 22 平台）**
- [x] **界面内自由调整字号设置（`font_scale`）**
- [x] **卡带/平台无图封面进一步美化**
- [x] **主题包与 Mod 示例文档**（见 [`docs/THEME_AND_MOD_GUIDE.md`](THEME_AND_MOD_GUIDE.md)）

## 已完成 / M14–M17 功能规划（对标 linkSlot / dArkOS / Mod 核心生态）

> **明确不做（Out of Scope）**：在线刮削器（Scraper）、成就系统（全局 / 单游戏 / RetroAchievements）、Web 端浏览器游玩。

### 1. 游戏库检索与文件管理（对标 linkSlot）
- [x] **全库拼音 / 首字母 / 关键词即时搜索**
- [x] **文件夹目录浏览模式**
- [x] **Web 端游戏重命名联动同步**

### 2. 单游戏核心选择、Mod 扩展核心与高阶模拟器（对标 linkSlot + Mod 生态）
- [x] **单游戏核心选择器**
- [x] **Mod 声明自定义核心与高阶模拟器扩展**

### 3. 游戏内操控、攻略与详情页（对标 linkSlot）
- [x] **游戏内单键改键与连发（Turbo）**
- [x] **游戏详情页（TXT 简介 + MP4 演示视频）**
- [x] **游戏内 TXT / EPUB 攻略阅读器**
- [x] **倒带（Rewind）与快进（FF）深度整合**

### 4. 画质、掌机色彩校正与 Web 端面板色温/BCSH（对标 linkSlot + dArkOS）
- [x] **护眼蓝光过滤**
- [x] **GB / GBC 调色板与全掌机色彩校正（含 GBA）**
- [x] **Web 端色温 / BCSH（亮度·对比度·饱和度·色相）面板调节**

### 5. 云存档进阶与 Web 运维工具（对标 linkSlot）
- [x] **多云 WebDAV / LinkSave 与冲突保护**
- [x] **Web 运维套件**（Web 端 OTA 在线升级、日志导出清理、在线文件管理器）
- [x] **系统时钟与存储自愈**

### 6. PortMaster GUI 适配（对标 dArkOS）
- [x] **PortMaster 图形界面适配**

### M15：Fast-Resume 续玩闭环 + 局域网文件共享与 SSH
- [x] **Fast-Resume（开机直进上次游戏）与崩溃熔断**
- [x] **退出自动存档 + 长按 A 从头开**
- [x] **SMB / FTP 文件共享与 SSH 服务（默认 `root` / `root`）**

### M16：Web 合集导入/导出 + `.fxp` 扩展包 + Lua 5.4 Mod 沙箱
- [x] **Web 合集导入 / 导出（Collection ZIP）**
- [x] **`.fxp` 扩展包（FluxUI Pack）**
- [x] **Lua 5.4 脚本 Mod 沙箱**

### M17：局域网联机（LAN Netplay）
- [x] **直启核心局域网联机（同 Wi-Fi 优先）**

### M18：Pocket AIS 极致启动/画质优化与专属 Web 运维（已合入 `main` @ `5dbeb510`）
- [x] **冷启动冲破 `< 3.0 s` + 内存压降**（PR #94–#101）：`mmap` 字体 + 首屏字形缓存 + 异步 `AppState` 调度，冷启稳在 `2.92–2.94 s`、`RssAnon ~14.7 MB`。
- [x] **Mali-G52 FourPass + Glow/Bezel 过绘消除与全着色器磁盘缓存**（PR #102 / #108 / #109 / #110）：GBA `balanced` 模式稳锁 `59.5–60.0 FPS`（GPU 负载降至 31–37%），`GameShader` / `GhostPass` / `OverlayShader` / `GlowPass` 缓存命中 `1–4 ms`。
- [x] **Pocket AIS 专属自定义关机充电动画 Web UI**（PR #105）：TF 卡 `p1` 7 帧 24-bit BMP 上传、预览、启用与还原。
- [x] **Pocket AIS 专属多平台 BIOS 解包与 60 FPS 零掉帧开机动画**（PR #106–#115，BaseOS Run #314 实机全绿）：`FXBA0001` 单文件容器 + 两级解耦预读流水线 + 零欠载音频直推 + 420ms Smoothstep 无缝转场 + PS1 过扫自动裁切（`256×191`）+ GBA 原生 `3:2` 同色边带无缝填充 + Sega CD `20.0s` 默认录制（上限 `24s`）。

## 里程碑路线图

- **M1 / M2（已合入 `main` @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM 显示、Linux `evdev` 全按键、`boot-cjk.ttc` 中文字体、22 平台目录、UART1 摇杆灯 7 色 + 彩虹 + 同色亮度脉冲。
- **M3（已合入 `main` @ `1f3536a7` / `9e348002`）**：极简杂志 × `linkSlot` UI、Mod 主题、启动动效、`flux-audio` 懒打开/1.2s 自动挂起消底噪与摇杆灯律动、RetroArch chroot 真机闭环。
- **M4 / M5（已合入 `main` @ `d1b85665` / `933b6316` / `3d1204f7`）**：进程内直启 `flux-libretro`、`HotkeyConfig`、`HOME` 0ms 内存挂起/瞬切恢复、Core Mods 四级扩展、后台挂起卡片与跑马灯。
- **M6 / M7（已合入 `main` @ `4d2e5dcc` / `d1d19afc`）**：嵌入式局域网 Web 管理台（`:8080`）、壁纸/摇杆灯主色同步、零重编平台 Overlay、收藏夹/最近游玩/游玩时长、`L2`/`R2` 首字母快跳、多盘选盘与 2GB 流式 ROM/封面上传。
- **M8（已合入 `main` @ `1c8bf04f`）**：即时存档缩略图、全平台 WebDAV 云存档（`flux-cloud`）、4 档滤镜/Bezel/金手指、FPS 浮层与 32 MiB 熔断回溯、`launch.sh` 单实例防重。
- **M9（已合入 `main` @ `b31fa4a5`）**：GLES2 原生小纹理 + Mali-G52 4 档 GPU 滤镜直出、背光与软休眠、异步 Wi-Fi/蓝牙 UI + 软键盘、摇杆灯/分体十字键防抖、RK3562 `cpufreq` 与 `/api/system/hardware`。
- **M10（已合入 `main` @ `9e01ae77`）**：直启异步双缓冲 GLES2 渲染线程（`schedutil` 稳锁 `59.5–59.8 FPS`）、三段动态 CPU 调频、`2×/3×/4×/6×` 可配快进与 15.5ms 护栏、纯 Rust `symphonia` 分平台 BGM、纯 Rust `zip` Web Mod/核心一键安装与安全校验。
- **M10.5（已合入 `main`）**：3D/光盘/移植平台启动链路修复、PCECD/MAME/SFC/FBNeo 直启兼容性修复、外置模拟器 `HOME+START` 强退兜底、`scanner.rs` 1 层子目录与大小写兼容。
- **M11（已合入 `main`）**：屏幕缩放持久化与智能点对点默认策略、CPU 动态 OPP 甜点定频/保底频、Mali-G52 GPU `devfreq` 联动、分平台默认性能档位表、直启 `.zip` ROM 自动解压。
- **M12（已合入 `main`）**：实机 20/21 核心平台全链路打通与稳帧压测、Wayland 沙箱与 `HOME`/`BACK` 热键闭环。
- **M13（已合入 `main` @ `ffc3b1bf`）**：GLES2 `Scanline`/`LcdGrid` 着色器修复、单 Pass 动态环境光反射边框与持久化开关、eMMC 24 个经典扩展平台补齐。
- **M14（已合入 `main` @ `735818f0` / PR #36–#46）**：BusyBox BaseOS Wi-Fi 后端与加密矢量锁、内置 OFL Noto 三字体回退链、TF 卡 `/mnt/sdcard/Fonts/` 自动加载 + Web 自定义字体热重载、`ab_glyph` 懒加载与精确 em 像素换算全量实机验收通过。
- **M15（已合入 `main` @ `a055d93` / PR #48–#51）**：Fast-Resume 无提示开机直进 + 退出自动存档/长按 A 从头开 + Web 开关 SMB/FTP（默认开）/SSH（默认关，统一 `root`/`root`）+ 4 档 RK3562 CPU/GPU OPP 与标定 PWM 风扇温控闭环。
- **M16（已合入 `main` @ `e74d926` / PR #52）**：Web 合集导入/导出（8 MiB 分片 + SHA-256 去重）+ `.fxp` 扩展包（FluxUI Pack）+ Lua 5.4 脚本 Mod 沙箱。
- **M17（已合入 `main` @ `4f380ad` / PR #53）**：直启核心多设备局域网联机（LAN Netplay，UDP 发现 / TCP 2P–4P 房间 / SHA-256 校验 / 锁步同步 / 宽限重连 / GBA Netpacket）。
- **M18（已合入 `main` @ `5dbeb510` / PR #94–#115）**：`< 3.0 s` 冷启动与 `RssAnon ~14.7 MB`、Mali-G52 FourPass/Glow 过绘消除与全着色器磁盘缓存、Pocket AIS 专属关机充电动画 & 60 FPS 零掉帧 BIOS 开机动画全链路验收通过。
