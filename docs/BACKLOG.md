# FluxUI 需求清单 (`docs/BACKLOG.md`)

记录已确认但暂未排入当前迭代的功能想法与后续里程碑。

## 待办 / P0 性能与显示进阶项（M11 候选）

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

## 待办 / P1 平台扩展与体验项

- [x] **按需扩展 eMMC 已预装的更多平台目录（超出当前 22 平台）**：
  - 背景：eMMC `/run/emmc-sys/usr/lib/libretro/` 与 `/usr/bin/start_*.sh` 实际预装了远超 22 个系统的核心与独立模拟器（如 WonderSwan / WSC `beetle_wswan`、PICO-8、OpenBOR、GZDoom、FreeJ2ME、SMS/SG-1000、MSX、Atari 2600/7800/Lynx、3DO、Virtual Boy、FDS、CPS1/2/3、Atomiswave/Naomi 等），当前 `config/platforms.toml` 仅精选了最常用的 22 个。
  - 目标：盘点 eMMC 全量可用 `.so` 核心与脚本，整理一份精选扩展平台包（或直接按「无 ROM 自动隐藏」策略扩充 `platforms.toml` / `platforms.d/`，既不臃肿又能即放即认）。
- [x] **界面内自由调整字号设置（`font_scale`）**：
  - 背景：当前 `M3` 掌机默认字号基线已在 Pocket AIS 实机确认舒适（`list_ratio = 0.55`、`visible_rows = 6`、3×4 平台网格），`ThemeScheme.font_scale`（钳制 `0.80..=1.60`）已就绪。
  - 目标：在前端设置页/快捷菜单内提供实时调整字号的档位或滑块（例如 `紧凑 0.85` / `标准 1.00` / `大字 1.15` / `特大 1.30`），持久化保存到用户配置并覆盖主题默认值，无需手改 `scheme.toml`。
- [x] **卡带/平台无图封面进一步美化**：后续支持 Mod 主题自定义剪影样式或色板。
- [x] **主题包与 Mod 示例文档**：整理一份面向社区的 `scheme.toml` / `mod.toml` 字段速查（见 [`docs/THEME_AND_MOD_GUIDE.md`](THEME_AND_MOD_GUIDE.md)）。

## 待办 / M14+ 功能规划（对标 linkSlot / dArkOS / Mod 核心生态）

### 1. 游戏库检索与文件管理（对标 linkSlot）
- [x] **全库拼音 / 首字母 / 关键词即时搜索**：跨平台全局检索 ROM，支持中文拼音首字母与模糊匹配。
- [x] **文件夹目录浏览模式**：在游戏列表支持「平铺模式」与「按子目录层级浏览」切换。
- [x] **Web 端游戏重命名联动同步**：在 Web 管理台重命名 ROM 时，自动同步重命名关联的 SRAM 存档、即时存档、缩略图与封面文件。

### 2. 单游戏核心选择、Mod 扩展核心与高阶模拟器（对标 linkSlot + Mod 生态）
- [x] **单游戏核心选择器**：允许在游戏详情/快捷菜单中按单个游戏覆盖平台默认核心并持久化保存。
- [x] **Mod 声明自定义核心与高阶模拟器扩展**：
  - 高阶独立模拟器（如 Vita3K-Plus 等）及自定义 libretro 核心统一通过 Mod 扩展机制分发与安装。
  - Mod 在 `mod.toml` 中声明自身提供的核心/启动器及其支持的平台列表（`platforms = [...]`）；只要 Mod 声明支持某平台，该平台下的任意游戏即可在「单游戏核心选择器」中直接选用该 Mod 提供的核心。

### 3. 游戏内操控、攻略与详情页（对标 linkSlot）
- [x] **游戏内单键改键与连发（Turbo）**：支持全 16 键分游戏/全局按键重映射与可调频率连发。
- [x] **游戏详情页（TXT 简介 + MP4 演示视频）**：展示游戏文字简介、元数据并支持循环播放本地 MP4 预览视频。
- [x] **游戏内 TXT / EPUB 攻略阅读器**：暂停菜单一键呼出，支持章节目录、自动编码识别、字体缩放与阅读进度/书签保存。
- [x] **倒带（Rewind）与快进（FF）深度整合**：完善快进/倒带热键联动与存档快照衔接体验。

### 4. 画质、掌机色彩校正与 Web 端面板色温/BCSH（对标 linkSlot + dArkOS）
- [x] **护眼蓝光过滤**：提供多档色温压黄/蓝光衰减开关。
- [x] **GB / GBC 调色板与全掌机色彩校正（含 GBA）**：内置 GB/GBC 经典调色板切换，并将真实 LCD 色域/伽马色彩校正覆盖 **GB / GBC / GBA**（含 GBA 经典偏亮色彩还原）。
- [x] **Web 端色温 / BCSH（亮度·对比度·饱和度·色相）面板调节**：在局域网 Web 管理页面新增屏幕色彩校准面板，提供色温与 BCSH 滑块实时调节、预设保存与一键恢复默认。

### 5. 云存档进阶与 Web 运维工具（对标 linkSlot）
- [x] **多云 WebDAV / LinkSave 与冲突保护**：支持多云端配置、基于 ROM SHA-256 的跨路径/跨文件名存档身份识别、同步冲突可视化选择界面以及 `.conflict` 自动安全备份。
- [x] **Web 运维套件**：Web 端 OTA 在线升级、系统/模拟器日志一键打包导出与清理、在线文件管理器。
- [x] **系统时钟与存储自愈**：SNTP 网络自动对时与时区配置、TF 卡只读挂载异常检测与 `fsck` 修复入口。

### 6. PortMaster GUI 适配（对标 dArkOS）
- [x] **PortMaster 图形界面适配**：优化 PortMaster GUI 在 Pocket AIS（1024×768 4:3）上的字体渲染与中英文排版，并统一 A/B 确认与返回按键映射。

## 待办 / M15–M17 下一阶段功能规划（已确认范围）

> **明确不做（Out of Scope）**：在线刮削器（Scraper）、成就系统（全局 / 单游戏 / RetroAchievements）、Web 端浏览器游玩。

### M15：Fast-Resume 续玩闭环 + 局域网文件共享与 SSH
- [x] **Fast-Resume（开机直进上次游戏）**：
  - 安全关机/重启（含游戏内关机）前自动保存当前状态并写入 `fast_resume.toml`，下次开机**不显示恢复提示，直接进入上次游戏**（需换游戏时由用户手动退出）；
  - **崩溃防死循环熔断**：进入恢复前写入 `fast_resume.attempting` 标记，正常运行数秒或正常退出后清除；若因坏档导致崩溃重启，下次开机检测到残留标记自动跳过恢复回到主界面（不占用 BaseOS 开机 `L1`/`R1` 前端选择键）；
  - **全核心分级适配**：
    - 直启核心（`flux-libretro`）：关机前写 `resume.state`，开机直接恢复画面；
    - 外置 RetroArch：启动覆盖配置开启 `savestate_auto_save` + `savestate_auto_load`，关机前优雅退出落盘 `.state.auto`，开机直拉恢复画面；
    - 独立模拟器（PPSSPP / DuckStation / DraStic / Flycast）：按 Pocket AIS 预装版本实测能力对接自动即时存档，不支持外部触发存盘的自动降级为开机直进该游戏；
    - PortMaster 等无即时存档程序：关机前优雅退出落盘游戏存档，开机跳过主界面直接拉起（Fast-Launch）。
- [x] **退出自动存档 + 长按 A 从头开**：
  - 全局与分平台可配置「进入时自动读档」「退出时自动存盘」，退出写入独立 `resume.state` + 缩略图（不覆盖手动槽位）；
  - 主界面**短按 A** 按配置续玩，**长按 A（~0.5s）** 强制跳过自动读档从头开始游戏。
- [x] **SMB / FTP 文件共享与 SSH 服务（默认 `root` / `root`）**：
  - **默认策略**：**SMB 默认开启**、**FTP 默认开启**、**SSH 默认关闭**，默认用户名和密码统一为 **`root` / `root`**，共享路径指向 `/mnt/sdcard`（屏蔽敏感配置目录）；
  - **界面分工**：三个独立开关统一放在 **Web 管理端**（保持掌机 27 行 START 菜单简洁）；掌机系统内仅保留只读状态展示（本机局域网 IP、SMB / FTP / SSH 当前启停状态与端口、默认用户名密码 `root` / `root`）。

### M16：Web 合集导入/导出 + `.fxp` 扩展包 + Lua 5.4 Mod 沙箱
- [x] **Web 合集导入 / 导出（Collection ZIP）**：
  - 按平台打包导出带 `fluxui-collection.json` 清单的 ZIP（含 ROM、封面、TXT/MP4 简介、攻略、金手指，默认不含存档防覆盖）；
  - Web 端支持 8 MB 分片上传导入，按 ROM SHA-256 自动去重。
- [x] **`.fxp` 扩展包（FluxUI Pack）**：
  - 统一扩展名为 **`.fxp`**（包名 `fluxui-pack-<id>-v<version>.fxp`），ZIP 容器 + 根目录 `pack.json`（逐文件 `size` / `sha256` 校验、路径白名单、`installed.json` 安装记录）；
  - 支持 `kind = "core"`（可选核心）、`kind = "platform"`（平台 + DAT + BIOS，不覆盖用户已有 BIOS）与 `kind = "theme"`（主题包）；Web 端支持上传/批量安装与一键卸载（卸载不碰 ROM、存档与用户配置）。
- [x] **Lua 5.4 脚本 Mod 沙箱**：
  - 在 `flux-mod` 引入内嵌 Lua 5.4 运行时（`mlua` vendored），支持 `action.json` + `main.lua` 钩子（`after_boot`、`before/after_upload`、`before/after_download`、`after_sync`、`manual` 手动动作卡片）；
  - 配套 `mod_permissions.toml` 细粒度权限授权表（默认隔离文件系统，仅按授权开放受限 API）与 Web 端权限管理页。

### M17：局域网联机（LAN Netplay）
- [x] **直启核心局域网联机（同 Wi-Fi 优先）**：
  - 在 `flux-libretro` 实现创建主机 / 局域网 UDP 广播发现加入 / 2P–4P 多设备房间座位管理，按 ROM SHA-256 校验同卡一致性；
  - 支持锁步同步、断线短时宽限、主机换卡通知，联机期间自动禁用金手指与云同步；
  - 优先覆盖 FC / SFC / MD / GBA（mGBA 电缆 & gpSP netpacket）；已实测 Pocket AIS `aic8800_fdrv` 驱动原生支持 STA + AP 并发（镜像未预装 `hostapd`/`dnsmasq`，专用热点直连留作后续可选评估）。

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
- **M14（已合入 `main` @ `735818f0` / PR #36–#46）**：BusyBox BaseOS Wi-Fi 后端与加密矢量锁、内置 OFL Noto 三字体回退链、TF 卡 `/mnt/sdcard/Fonts/` 自动加载 + Web 自定义字体热重载、`ab_glyph` 懒加载与精确 em 像素换算（冷启动 ~26s → `~2s`，`VmRSS` ~729 MB → `~81.4 MB`）全量实机验收通过。
- **M15（已合入 `main` @ `a055d93` / PR #48–#51）**：Fast-Resume 无提示开机直进 + 退出自动存档/长按 A 从头开 + Web 开关 SMB/FTP（默认开）/SSH（默认关，统一 `root`/`root`）+ 4 档 RK3562 CPU/GPU OPP 与标定 PWM 风扇温控闭环。
- **M16（已合入 `main` @ `e74d926` / PR #52）**：Web 合集导入/导出（8 MiB 分片 + SHA-256 去重）+ `.fxp` 扩展包（FluxUI Pack）+ Lua 5.4 脚本 Mod 沙箱。
- **M17（已合入 `main` @ `4f380ad` / PR #53）**：直启核心多设备局域网联机（LAN Netplay，UDP 发现 / TCP 2P–4P 房间 / SHA-256 校验 / 锁步同步 / 宽限重连 / GBA Netpacket）。
