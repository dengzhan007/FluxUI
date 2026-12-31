# Pocket AIS & BaseOS 真机硬件契约与不变量 (`docs/HARDWARE_QUIRKS.md`)

本文档记录 **AISLPC Pocket AIS（Rockchip RK3562，1024×768 4:3，Mali-G52 Bifrost）+ BaseOS-MultiFrontend** 在真机带机调试中验证通过的底层契约。**任何重构（包括模块拆分与桌面端适配）都严禁破坏以下不变量。**

## 1. 显示与图形（KMSDRM + Mali Bifrost G52 GLES2）

- **GPU 与驱动**：`ARM / Mali-G52`（`libmali-bifrost-g52-g29p1.so`，无桌面 OpenGL）。**不要**引入 Mesa 桌面 GL 或依赖 `llvmpipe`，它们与 `libmali` 冲突且体积臃肿。
- **动态加载与渲染路径（`crates/flux-app/src/sdl2.rs`）**：
  - 通过 `libloading` 运行时动态加载 `libSDL2-2.0.so.0`（回退 `libSDL2-2.0.so`）与 `libGLESv2.so.2`（回退 `libGLESv2.so`），保持零编译期 SDL2 C 头文件耦合。
  - **必须**创建 `SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN_DESKTOP`（桌面调试回退 `SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN`），走 **GLES2 全屏纹理四边形（`c.bgr` 通道 swizzle）+ `SDL_GL_SwapWindow`** 上传 CPU `Canvas` 帧缓冲。
  - **禁止**改回 `SDL_CreateRenderer` 或纯软件 `SDL_GetWindowSurface`：在 RK3562 KMSDRM + Mali-G52 上已实测会导致黑屏或无法出画。
- **双缓冲 KMSDRM 连续刷 2 帧（`dirty_frames = 2`）**：
  - 每次状态变化或主题切换后，`ui.rs` 必须将 `dirty_frames` 置为至少 `2`，保证双缓冲前后两个 scanout buffer 都拿到最新画面，否则实机会出现画面撕裂、旧帧闪回或按键后 UI 看似“没反应”。
  - 动画静止且 `dirty_frames == 0` 时进入事件等待休眠，保持低 CPU 占用。
- **启动外部模拟器前的显示移交**：
  - 调用 `retroarch` / `baseos-emmc-bridge exec` / `direct` 启动游戏前，**必须释放** FluxUI 持有的 SDL Window、GL Context 与 KMSDRM master 占用（避免外部程序报 DRM master busy）。
  - 游戏进程退出返回 FluxUI 后，重新初始化显示上下文与 `dirty_frames = 2` 并恢复当前平台摇杆灯颜色。

## 2. 输入子系统（Linux `evdev` 直读与实体按键布局）

Pocket AIS 实机不能单纯依赖 SDL Joystick 默认映射（曾实测导致**方向键无效、右摇杆无效、SELECT 无效、START 退出无效**）。当前 `sdl2/evdev.rs` 中的 Linux `/dev/input/event*` 直读路径是硬契约，重构拆分时必须完整保留：

- **实体按键人体工学布局（真机实测确认）**：
  - **屏幕左侧（从上到下）**：左摇杆 → 十字键 → `BACK` 与 `HOME`（底部相邻）
  - **屏幕右侧（从上到下）**：`ABXY` → 右摇杆 → `SELECT` 与 `START`（底部同排）
  - **机身顶部**：常规 `L1/L2`、`R1/R2`；顶部靠右（从左到右）为 `Vol-`、`Vol+`、`Power`。
  - **热键设计红线**：**禁止**设计同侧单手跨度别扭的组合键（如 `SELECT + X`）；系统单键优先绑定左下专用 `BACK` / `HOME`，组合键采用双手对称方式（如 `BACK + 右侧键/R1/R2`，`START + 左侧键/L1`）。
- **64 位 Linux `ioctl` 常量**：
  - `EVIOCGBIT(EV_KEY, 96) = 0x8060_4521`
  - `EVIOCGBIT(EV_ABS, 16) = 0x8010_4523`
  - `EVIOCGABS(code) = 0x8018_4540 + code`
  - `sizeof(input_event) = 24`，`sizeof(input_absinfo) = 24`
- **已实机验证的键码映射（对应 BaseOS `baseos-control-center-input.h`）**：
  - `BTN_SOUTH (0x130)`：物理 `B`（返回/取消）
  - `BTN_EAST (0x131)`：物理 `A`（确认/启动）
  - `BTN_NORTH (0x133)`：物理 `X`（切换主题 `ToggleTheme`）
  - `BTN_WEST (0x134)`：物理 `Y`（平台网格/菜单 `PlatformMenu`）
  - `BTN_TL (0x136)` / `BTN_TR (0x137)`：`L1` / `R1`（切换平台/分类）
  - `BTN_SELECT (0x13a)`：平台网格/菜单 `PlatformMenu`
  - `BTN_START (0x13b)`：退出到诊断页/主选单 `Exit`
  - `BTN_MODE (0x13c)`：`HOME`（游戏内挂后台 / 主界面瞬切恢复）
  - `BTN_TRIGGER_HAPPY1 (0x2c0)` / `KEY_BACK (158)`：Pocket AIS `FN/BACK`（游戏内独立追踪：短按暂停菜单 / 长按退出，不可与面键 `B` 混用）
  - 十字键：`BTN_DPAD_UP/DOWN/LEFT/RIGHT (0x220..0x223)` 与 `ABS_HAT0X (0x10)` / `ABS_HAT0Y (0x11)` 并存，两者都必须支持。
- **左右双摇杆（`ABS_X=0x00`, `ABS_Y=0x01`, `ABS_RX=0x03`, `ABS_RY=0x04`）**：
  - 必须通过 `EVIOCGABS` 动态读取设备真实 `minimum`/`maximum` 并归一化（不要写死 `-32768..32767`），同时保留死区阈值与回中状态去抖。
- **霍尔扳机（L2/R2，后续扩展）**：
  - 若后续接入 `ABS_Z` / `ABS_RZ`（或 `BTN_TL2` / `BTN_TR2`），同样应通过 `EVIOCGABS` 动态读取范围并做滞后防抖。

## 3. 摇杆灯协议（`/run/baseos-led.sock` + UART1）

底层 MCU 挂载于 `/dev/ttyS1`（`9600 8N1`，单字节指令约 `1.04 ms/byte`），电源门控为 `/sys/kernel/debug/regulator/vcc-led/enable`。前端**绝不直接写串口**，统一通过非阻塞 Unix 数据报 socket（`SOCK_DGRAM`，权限 `0666`）发送 UTF-8 文本指令给 `baseos-ledd`：

- **默认 Socket 路径**：`/run/baseos-led.sock`（可用 `FLUXUI_LED_SOCKET` 覆盖）。
- **合法硬件颜色枚举（7 色 + 彩虹 + 关）**：
  - `green` (1)、`blue` (2)、`red` (3)、`cyan` (4)、`yellow` (5)、`magenta` (6)、`white` (7)、`rainbow` (8)、`off` (9)
  - 注意：硬件仅支持这 7 种静态纯色，无法显示任意连续 RGB，超出枚举的颜色会被 `baseos-ledd` 量化。
- **完整指令集**：
  - `mode <name>`：设置静态颜色或 MCU 原生动画（如 `mode cyan`、`mode rainbow`）
  - `bri <0-4>`：硬件 4 档亮度（`0`=关，`1`=25%，`2`=50%，`3`=75%，`4`=100%）
  - `beat <1-4> [color]`：单字节节拍脉冲（如 `beat 4 red`）
  - `audio <lvl>`：0..100 单包络律动（静音 1.5s 转原生呼吸，3s 恢复）
  - `audio <lvl> <bass> <mid> <treb>`：3 频段平滑色轮律动（低音红/洋红，中音黄/绿，高音青/蓝）
  - `rgb <r> <g> <b>`：自动量化到 7 色 + 4 档亮度
  - `restore`：恢复 `/data/led.conf` 持久化状态
  - `off` / `stop`：关灯并切断 `vcc-led` 供电
- **已验证交互细节**：
  - **同色切换亮度脉冲**：当相邻两个平台配置了相同的 LED 颜色时，切平台时先发 `bri 1`、约 70ms 后恢复 `bri 4`（非阻塞定时，绝不 `sleep` 卡住 UI 主线程），让用户仍有明显切换反馈。
  - **节流上限**：`baseos-ledd` 支持 **20–60 Hz** 非阻塞发送；后续若接入音频律动，建议节流到 **20–30 Hz**，避免在 9600 波特串口上堆积排队。
- **退出恢复**：`launch.sh` 必须在 `EXIT/INT/TERM` trap 中调用 `/usr/sbin/baseos-led restore`（若存在）。

## 4. BaseOS 运行时、启动器与系统环境

- **环境变量契约（由 FluxOS 原生启动器注入；旧 `packaging/baseos/launch.sh` 已退役）**：
  - `BASEOS_PACKAGE_DIR`：前端包根目录
  - `BASEOS_GAMES_DIR` → `FLUXUI_GAMES_DIR`（默认 `/mnt/sdcard/Games`）
  - `BASEOS_SAVES_DIR` → `FLUXUI_SAVES_DIR`（默认 `/mnt/sdcard/Saves`）
  - `BASEOS_BIOS_DIR` → `FLUXUI_BIOS_DIR`（默认 `/mnt/sdcard/Bios`）
  - `BASEOS_INSTANCE_DIR` → `FLUXUI_INSTANCE_DIR`（默认 `/mnt/sdcard/.baseos/instances/fluxui--pocket-ais`）
  - `SDL_VIDEODRIVER=kmsdrm`、`SDL_AUDIODRIVER=alsa`
  - **日志规范**：启动输出重定向到 `/tmp/fluxui.log`（`>/tmp/fluxui.log 2>&1`）。
- **三种启动方式契约（`crates/flux-core/src/launcher.rs`）**：
  - `RunnerKind::Retroarch`：实机存在 `/usr/sbin/baseos-emmc-bridge` 时，经 `/usr/sbin/baseos-emmc-bridge exec /usr/bin/retroarch -L /usr/lib/libretro/<core> <chroot_rom_path>` 启动（桌面或无 bridge 环境回退 `retroarch -L <core> <rom_path>`）。
  - `RunnerKind::EmmcBridge`：`/usr/sbin/baseos-emmc-bridge exec <target> <chroot_rom_path>`（用于独立模拟器与 PortMaster 等需要访问 eMMC 运行环境的 target）。
  - `RunnerKind::Direct`：`<core_or_binary> <rom_path>`
- **`baseos-emmc-bridge` chroot 绑定路径契约（实机已验证 `/run/emmc-sys`）**：
  - `Games` / `Roms`（`/mnt/sdcard/Games` 或 `/mnt/sdcard/Roms`）→ `/storage/roms`
  - `BIOS`（`/mnt/sdcard/BIOS`）→ `/storage/roms/bios`
  - `Saves`（`/mnt/sdcard/Saves`）→ `/storage/saves`
  - `Ports`（`/mnt/sdcard/Games/Ports` 或 `/mnt/sdcard/Roms/PORTS` / `ports`）→ `/storage/roms/ports`
  - 实机核心目录：64 位 `/usr/lib/libretro/*_libretro.so`（主用，120 个核心），32 位 `/usr/lib32/libretro/`（仅 3 个兼容核心）；`retroarch` 位于 `/usr/bin/retroarch`；独立模拟器位于 `/usr/bin/ppsspp`、`/usr/bin/duckstation-sa`、`/usr/local/bin/mupen64plus`、`/usr/bin/yabasanshiro`、`/usr/bin/flycast`、`/usr/bin/start_portmaster.sh`（`ruffle-leafos` 当前固件未预装）。
- **中文字体路径**：
  - 实机可用中文字体优先级首项为 **`/usr/share/baseos/boot-cjk.ttc`**。桌面端可额外增加 `FLUXUI_FONT_PATH` 与常见 Windows/Linux CJK 字体回退，但不得移除 `/usr/share/baseos/boot-cjk.ttc`。
- **音频设备**：
  - Pocket AIS 使用 RK817 ALSA `card0`，外部模拟器默认走 `SDL_AUDIODRIVER=alsa`。

## 5. 生态衔接预留（M5/M6 参考）

- **存档与云同步（`LinkSave`）**：`crates/flux-core/src/launcher.rs` 已预留 `LaunchHook` trait（`pre_launch` / `post_exit`），后续对接 WebDAV / `LinkSave` 时统一基于 `FLUXUI_SAVES_DIR` 进行增量对比与同步，不得阻塞离网启动。
- **局域网 Web 管理端（`flux-web` / `linkSlot`）**：共享 `flux-mod` 的 `UserPrefs`、`HotkeyConfig`、`ThemeScheme` 与 Core Mod 发现逻辑，支持网页端自定义热键与核心切换，默认不拖慢无网络场景下的冷启动速度。
