# M9 Spec：GLES2 GPU 满帧加速与系统硬件控制中心（`M9-gpu-accel-system-controls`）

- **状态**: Spec 定稿，待 `Antigravity` 实施
- **分支**: `feat/m9-gpu-accel-system-controls`（基于 `main @ 1c8bf04f`）
- **前置里程碑**: M1–M8（PR #1–#9 已全部合入 `main`）

## 1. 背景与目标

在 Pocket AIS（RK3562 + Mali-G52）真机实测 `FLUXUI_BENCH_FPS=1`（mGBA《釉色》）发现：CPU 已跑满 `2.016 GHz`，但单帧总耗时达到 `17.9 ms`（`core=7.9 ms + blit=2.8 ms + present=7.2 ms`），导致帧率掉到 `50–58 FPS`。核心原因是直启游戏仍在走 **CPU 20.5× 软缩放 + 每帧 `glTexSubImage2D` 上传 3.15 MB 全屏纹理 + 逐帧 `dlsym`**。

因此 M9 以 **GPU 直出满帧加速** 为 P0 优先级，同步补齐掌机最后 4 项核心系统硬件控制能力：

1. **P0 — GLES2 原生小纹理 + GPU 滤镜着色器直出**：把直启游戏 `blit + present` 从 `10.0 ms` 压至 `< 2.0 ms`，重负载 GBA 稳锁 `59.5–59.7 FPS`。
2. **P1 — 屏幕背光亮度与休眠待机**：自动探测 RK3562 PWM 背光，支持掌机/Web 调节与息屏省电软休眠（100% 可唤醒、不丢 KMSDRM 上下文）。
3. **P2 — Wi-Fi 与蓝牙管理 UI**：非阻塞异步扫描、虚拟键盘输密连接、已保存网络与蓝牙外设/耳机配对管理。
4. **P3 — 摇杆灯开关/亮度档位 与 分体十字键防抖档位（默认关闭）**：完善 `baseos-ledd` 亮度/开关控制，并在 `evdev.rs` 加入可切换的分体十字键防误触防抖。
5. **P4 — RK3562 性能模式**：全局与按平台自动切换 `cpufreq` 调频策略（省电 / 均衡 / 性能）。

---

## 2. P0：GLES2 原生小纹理与 GPU 滤镜直出管线

### 2.1 缓存 GLES2 函数指针（消除逐帧 `dlsym`）
- 在 `crates/flux-app/src/sdl2/gles2.rs` 新增内部结构体 `GlFns`，在 `Gles2Pipeline::new` 阶段一次性解析全部高频 GL 函数指针（`glViewport`、`glClearColor`、`glClear`、`glUseProgram`、`glActiveTexture`、`glBindTexture`、`glTexImage2D`、`glTexSubImage2D`、`glTexParameteri`、`glUniform1i`、`glUniform2f`、`glEnableVertexAttribArray`、`glVertexAttribPointer`、`glDrawArrays`、`glEnable`、`glDisable`、`glBlendFunc`），`draw_argb` 与新游戏直出路径 **严禁每帧调用 `self.lib.get(...)`**。
- 同步在 `crates/flux-app/src/sdl2/mod.rs` 缓存 `SDL_GL_SwapWindow` 函数指针。

### 2.2 游戏原生小纹理 + Mali-G52 GPU 滤镜着色器
- 在 `Gles2Pipeline` 增加独立游戏管线资源：
  - `game_tex_id`: 仅按核心原生尺寸（如 GBA `240×160` = **150 KB**，SNES `256×224`）分配，尺寸变化时才调 `glTexImage2D`，每帧仅 `glTexSubImage2D` 上传原生小帧（数据量较 3.15 MB 缩小 **~21 倍**）。
  - `game_program`: 支持 `uniform int u_filter`、`uniform vec2 u_src_size`、`uniform vec2 u_dst_size`：
    - `0 = None`：`GL_NEAREST`，原色锐利输出（保持 `c.bgr` swizzle）；
    - `1 = Scanline`：`GL_NEAREST`，奇数目标像素行亮度 `× 0.72`；
    - `2 = LcdGrid`：`GL_NEAREST`，放大倍数 `>= 2×` 时在源像素边界处轻微暗化模拟掌机点阵网格；
    - `3 = SharpBilinear`：`GL_LINEAR` 配合片元着色器中基于 `u_src_size` 的锐利双线性 UV 重映射，零 CPU 混合开销。
  - 顶点矩形按 `compute_dest_rect(src_w, src_h, aspect_ratio, win_w, win_h, aspect_mode)` 映射到 NDC `[-1, 1]`，黑边由 `glClear(GL_COLOR_BUFFER_BIT)` 零成本填充。
- **Bezel 与游戏内轻量浮层（FPS / Toast / 音量 / Rewind）**：
  - Bezel 边框加载后一次性上传到独立 `bezel_tex_id`（`1024×768` 静态纹理，游戏运行期间零重复上传），开启 `GL_BLEND`（`GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA`）硬件叠加；
  - 游戏内浮层（FPS 胶囊 / Rewind / Toast / 音量 OSD）仅在有活跃浮层时渲染到独立小尺寸或按需脏更新的 `overlay_tex_id`（例如 FPS 文本每 `250ms` 才重绘并上传一次，非更新帧直接复用 GPU 纹理硬件叠加，**禁止每帧重绘 3.15 MB Canvas**）。
  - 暂停菜单仍复用原有全屏 `Canvas` + `draw_argb` 路径，零回归风险；无 GPU / 桌面测试桩保留软件回退路径。

### 2.3 性能验收硬指标
- Pocket AIS 实机运行 `FLUXUI_BENCH_FPS=1` + mGBA《釉色》（开启/关闭 FPS 浮层与 4 档滤镜）：
  - `blit + present` 合计 **`< 2.0 ms`**（原 `10.0 ms`）；
  - 有效帧率稳定 **`59.5–59.7 FPS`**，无 `pageflip: -16`。

---

## 3. P1：屏幕背光亮度与休眠待机

### 3.1 背光控制器（`crates/flux-app/src/ui/sysinfo.rs` 或新增 `hwctrl.rs`）
- 自动扫描 `/sys/class/backlight/*` 找到含 `brightness` 与 `max_brightness` 的节点（支持环境变量 `FLUXUI_BACKLIGHT_DIR` 便于单元测试 mock）。
- 亮度百分比 `5..=100` 线性（或轻微感知曲线）映射至 `1..=max_brightness`，常规调节禁止降到 0 防黑屏无法盲操；休眠熄屏时才写 `0`。
- 持久化到 `UserPrefs.brightness_pct: Option<u8>`（默认 `80`），启动时自动应用。
- 快捷调节：在系统设置提供亮度条，同时支持全局快捷调节（或在暂停菜单增加亮度项）+ Web 端 API 联动。

### 3.2 自动息屏与电源键软休眠
- `UserPrefs.sleep_timeout_secs: u32`（选项：`0=关闭 / 60 / 180 / 300 / 600`，默认 `180` 秒；游戏进行中持续有按键活动不触发）。
- 触发条件：主界面无操作达到超时，或短按物理电源键（`evdev` `KEY_POWER` = 116，注意区分长按硬关机）。
- **软休眠动作（安全不丢 KMSDRM 上下文）**：
  1. 若在直启游戏中触发，先自动暂停游戏并保存 SRAM；
  2. 记录当前亮度后将背光设为 `0`，关闭摇杆 LED（`led.brightness(0)`），挂起音频流；
  3. 主循环切入低功耗休眠态（每 50ms 轮询一次 `evdev`，跳过渲染与 `present`）；
  4. 任意按键或再次短按电源键立即唤醒：恢复背光亮度与 LED 状态，并**吞掉唤醒的那一次按键**避免误启动游戏。

---

## 4. P2：Wi-Fi 与蓝牙管理 UI

### 4.1 后端封装（`crates/flux-app/src/ui/network.rs`）
- 通过后台线程异步执行系统命令（**严禁在 60 FPS UI 线程同步阻塞调用**），自动探测可用后端：
  - **Wi-Fi**：优先 `nmcli`，回退 `wpa_cli` + `ip`；支持读取开关状态、当前连接 SSID 与本机 IP、异步扫描附近 Wi-Fi（按信号强度去重排序）、连接（已保存直连 / 新网络输密连接）、断开与忘记网络。
  - **蓝牙**：通过 `bluetoothctl`（无设备/未安装时优雅提示不可用）；支持电源开关、异步扫描周边设备（过滤无名杂讯）、配对/信任/连接/断开/移除。
- **安全与隐私**：Wi-Fi 密码不写入日志，不以明文暴露在调试输出中。

### 4.2 掌机交互 UI（系统设置子页 + 虚拟键盘）
- 系统设置新增「Wi-Fi 网络」与「蓝牙设备」两个子页入口：
  - 列表清晰展示 SSID/设备名、信号格/类型、加密锁、已连接徽章；
  - 选中加密新 Wi-Fi 时弹出轻量 **掌机屏幕软键盘（OSK）**（方向键选字、`A` 输入、`X` 退格、`Y` 切换大小写/符号、`START` 确认提交、`B` 取消）。

---

## 5. P3：摇杆灯开关/亮度档位 与 分体十字键防抖档位

### 5.1 摇杆灯开关与亮度档位
- `UserPrefs` 新增：
  - `led_enabled: bool`（默认 `true`）；
  - `led_brightness: u8`（`1..=4`，默认 `3`）。
- 当 `led_enabled == false` 时，向 `baseos-ledd` 发送 `bri 0` 并屏蔽后续律动/主题变色包；开启时按 `led_brightness` 发送 `bri <1..=4>` 并恢复当前主题/壁纸/平台色。
- 系统设置与 Web 管理台均可实时切换。

### 5.2 分体十字键防抖档位（默认关闭）
- `crates/flux-mod/src/lib.rs` 新增枚举：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum DpadDebounceTier {
      #[default]
      Off,     // 0ms，默认关闭，零额外延迟
      Light,   // 12ms 释放消抖
      Medium,  // 20ms 释放消抖
      Strong,  // 30ms 释放消抖
  }
  ```
- 在 `crates/flux-app/src/sdl2/evdev.rs` 中接入 `DpadDebounceFilter`：
  - 仅作用于十字键方向轴/按键（`ABS_HAT0X`/`ABS_HAT0Y` 与 `BTN_DPAD_*`），绝不影响 `A/B/X/Y/L/R/START/SELECT`；
  - `Off` 档完全直通（0 开销）；开启档位时在释放/反向抖动窗口内抑制机械回弹抖动，并支持通过 `UserPrefs.dpad_debounce` 在系统设置与 Web 端实时热生效。

---

## 6. P4：RK3562 性能模式

- `crates/flux-mod/src/lib.rs` 新增：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum PerfProfile {
      PowerSave,   // powersave（若不可用则回退 schedutil）
      #[default]
      Balanced,    // schedutil / ondemand
      Performance, // performance（锁满 2.016 GHz）
  }
  ```
- `UserPrefs` 新增 `perf_profile: PerfProfile` 与 `platform_perf: BTreeMap<String, PerfProfile>`（均为 `#[serde(default)]`）。
- 在 `sysinfo.rs` / `hwctrl.rs` 实现 `apply_perf_profile(profile)`：遍历 `/sys/devices/system/cpu/cpufreq/policy*/scaling_governor`（回退 `cpu0/cpufreq/scaling_governor`），对照 `scaling_available_governors` 选择最佳匹配写入（桌面无权限时静默跳过）。
- 生命周期：启动重负载平台游戏时若配置了 `platform_perf` 自动切档，退出回主界面自动恢复全局 `perf_profile`。

---

## 7. Web 管理台联动（`crates/flux-web`）

- 新增 `GET/POST /api/system/hardware`（或并入配置接口）：统一读取/热更新背光亮度、休眠超时、摇杆灯开关与亮度档位、分体十字键防抖档位、RK3562 性能模式及当前 CPU 频率/策略展示。
- `index.html` 在系统/增强面板补充对应控件，修改后通过既有 `reload_counter` 免重启生效。

---

## 8. 测试与验收标准

### 8.1 自动化测试（`RUSTFLAGS="-D warnings" cargo test --workspace` 全绿）
1. **GPU 管线与 NDC 映射**：`compute_dest_rect` → NDC 坐标转换、4 档滤镜枚举与着色器源码完整性单测。
2. **背光与性能策略**：使用临时目录 mock sysfs（`brightness`/`max_brightness`、`scaling_governor`/`scaling_available_governors`）验证百分比换算、5% 下限保护、休眠熄屏/恢复、调频回退逻辑。
3. **分体十字键防抖**：`DpadDebounceFilter` 在 `Off` 档直通、`Light`/`Medium`/`Strong` 档过滤 5ms/15ms 机械抖动脉冲且正常长按零丢失单测。
4. **Wi-Fi / 蓝牙解析器**：`nmcli` / `bluetoothctl` 输出解析单测（含中文 SSID、信号排序、去重、无工具优雅降级）。
5. **交叉编译**：`cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告。

### 8.2 Pocket AIS 真机闭环验收
1. **P0 帧率硬验收**：部署后运行 `FLUXUI_BENCH_FPS=1` 进入 mGBA《釉色》，实测并贴出日志确认 **`blit + present < 2.0 ms`**、**`eff` 稳定 `59.5–59.7 FPS`**（分别验证无滤镜、扫描线、LCD 网格、开启 FPS 浮层）。
2. **硬件控制验收**：
   - 验证背光亮度调节与电源键/超时软休眠唤醒（唤醒后画面与输入正常，不丢 DRM）；
   - 验证摇杆灯开关与 1–4 亮度档位切换；
   - 验证 RK3562 性能模式切换（`scaling_governor` 与 `scaling_cur_freq` 实测变化）；
   - 验证 Wi-Fi 列表扫描与蓝牙状态读取不卡顿主界面；验收后恢复默认设置。
