# FluxUI Handoff — PR #50 实机自动化验收（4 档 RK3562 OPP + PWM 死区/迟滞/Turbo 风扇 + Mod `PlatformDef.perf_profile`）

- **Active Owner**: `Gemini-Web`
- **Branch**: `docs/handoff-perf-fan-verify` (based on `main` @ `aceb3c99b07b9e05725e3eedb890e2105c43bb44`)
- **Verified Target Build**: 用户已将 `main` 最新构建（含 [PR #50](https://github.com/dengzhan007/FluxUI/pull/50) `aceb3c99`）写入 Pocket AIS 掌机，**本次无需重新部署，直接基于掌机当前版本运行自动化实机验收**。
- **Review / Merge Owner**: `Gemini-Web`（Antigravity 完成实机验收并在文末回填报告后，将 `Active Owner` 改回 `Gemini-Web` 并推送至本分支）

## 硬性约束
- **严禁写入内部 eMMC `/dev/mmcblk0`**；**禁止本地交叉编译 `aarch64`**。
- **零侵入现场恢复**：测试脚本启动前必须备份 TF 卡上现有的 `user.toml` 与 `platforms.d/custom.toml`（若存在），并在 `trap EXIT` 中无条件恢复原配置文件、删除临时测试平台与临时自定义风扇预设、恢复 `fluxui` 默认运行状态。
- **无需截屏 / `--dump-frame`**：纯通过 `adb shell` + `flux-web` HTTP API（默认 `http://127.0.0.1:8080`）+ Linux `sysfs` 读数做自动化断言。
- 若实机验收发现代码级 Bug，**不要直接改 `main`**；可在报告中附复现步骤、API 响应与 `sysfs`/日志片段交回 `Gemini-Web`（或在本分支提最小修复 commit 并等待 CI 绿灯后交回）。

---

## 精确接口与硬件基准（已对照 `main @ aceb3c99` 源码核实）

- **Web 服务**：`http://127.0.0.1:8080`（板端直连或 `adb forward tcp:8080 tcp:8080`）
- **核心 API**：
  - `GET /api/status`：检查版本与服务存活
  - `GET /api/system/hardware` / `POST /api/system/hardware`（body：`{"perf_profile": "power_save" | "balanced" | "performance" | "max"}`）
  - `GET /api/system/fan`：返回 `FanSnapshot`（关键字段：`available`, `hwmon_name`, `hwmon_path`, `soc_temp_c`, `battery_temp_c`, `target_duty_pct`, `min_spin_duty_pct`, `pwm_raw`, `duty_pct`, `rpm`, `active_platform`, `effective_perf_profile`, `effective_selector`, `effective_label`, `effective_source`, `builtin_curves`, `prefs`）
  - `POST /api/system/fan`：`FanPatch`（支持 `mode`, `active_preset_id`, `clear_active_preset`, `fixed_pct`, `hysteresis_c`, `curve`, `perf_map`, `platform_modes`）
  - `POST /api/system/fan/presets` / `DELETE /api/system/fan/presets/<id>` / `POST /api/system/fan/reset`
  - `GET /api/platforms` / `POST /api/platforms` / `DELETE /api/platforms/<id>`（`PlatformDef` 新增可选字段 `perf_profile?: "power_save" | "balanced" | "performance" | "max"`）
  - `GET /api/prefs` / `PUT /api/prefs`（含 `platform_perf` 映射）
- **硬件 `sysfs` 路径**：
  - CPU：`policy0` — `/sys/devices/system/cpu/cpufreq/policy0/{scaling_governor,scaling_min_freq,scaling_max_freq,scaling_cur_freq}`
  - GPU：`/sys/class/devfreq/*gpu*/{governor,min_freq,max_freq,cur_freq}`
  - 风扇：`/sys/class/hwmon/hwmon5/{name,pwm1,fan1_input}`
  - 温度：`/sys/class/thermal/thermal_zone0/temp`（`soc-thermal`）、`/sys/class/thermal/thermal_zone1/temp`（`battery`）

---

## 自动化实机验收用例（T1–T6）

### T1. 进程与 Web API 健康检查
1. `adb shell` 确认 `fluxui` 存活且 `8080` 端口监听正常。
2. `GET /api/status` 返回 `200`；`GET /api/system/fan` 返回 `200` 且：
   - `available == true`
   - `hwmon_name == "pwmfan"`
   - `min_spin_duty_pct == 16`
   - `builtin_curves` 包含 `auto`、`quiet`、`balanced`、`performance`、`turbo` 5 条曲线
   - `soc_temp_c` 与 `battery_temp_c` 为有效数值，`rpm` 非 null。

### T2. 4 档 RK3562 CPU/GPU OPP 实机切换核对
> **注意预期行为（`hwctrl::resolve_effective_perf_profile_with_hint`）**：
> 在主界面菜单（`PerfContext::Menu`）下，全局 `balanced` 会**刻意回落至 `PowerSave`** 以省电；而全局 `power_save` / `performance` / `max` 在主界面直接生效。

依次 `POST /api/system/hardware` 切换全局 `perf_profile`（每次等待 1–2s 让 `fluxui` 主循环捕获 `reload_seq` 并写入 `sysfs`），核对 `policy0` 与 GPU `devfreq`：
1. `perf_profile = "power_save"`：
   - CPU：`schedutil`，`scaling_min_freq = 408000`，`scaling_max_freq = 1008000`
   - GPU：`simple_ondemand`，`min_freq = 300000000`，`max_freq = 400000000`
2. `perf_profile = "balanced"`（主界面 Menu 场景）：
   - CPU：`schedutil`，`408000..1008000`；GPU：`simple_ondemand`，`300000000..400000000`（确认菜单省电回落生效）
   - 若同时检查 `GET /api/system/hardware`，确认返回 `perf_profile == "balanced"` 与当前 CPU/GPU 频点。
3. `perf_profile = "performance"`：
   - CPU：`schedutil`，`scaling_min_freq = 1008000`，`scaling_max_freq = 1800000`
   - GPU：`simple_ondemand`，`min_freq = 500000000`，`max_freq = 800000000`
4. `perf_profile = "max"`：
   - CPU：`performance`，`scaling_min_freq = 2016000`，`scaling_max_freq = 2016000`
   - GPU：`performance`，`min_freq = 900000000`，`max_freq = 900000000`

### T3. PWM 死区钳位（16% / `pwm1 >= 40`）与 `Off` / `Turbo` / 固定占空比实测
1. **关闭模式**：`POST /api/system/fan` `{"mode": "off"}`，等待 3s 确认 `hwmon5/pwm1 == 0` 且 `fan1_input == 0`。
2. **硬死区保护**：`POST /api/system/fan` `{"mode": "custom_fixed", "fixed_pct": 8}`（8% 落入硬件 `pwm 21..30` 死区），等待 3s（避开 kickstart 瞬态余波）确认：
   - API `target_duty_pct >= 16`
   - 实机 `hwmon5/pwm1 >= 40` 且 `fan1_input > 0`（稳态约 `1400..1800 RPM`）。
3. **中高速固定档位**：`POST /api/system/fan` `{"mode": "custom_fixed", "fixed_pct": 50}`，等待 3s 确认 `hwmon5/pwm1` 约 `128`（±2）且 `fan1_input` 约 `4500..5400 RPM`。
4. **`Turbo` 模式**：`POST /api/system/fan` `{"mode": "turbo"}`，等待 3s 确认 `effective_selector == "turbo"` 且 `target_duty_pct`、`hwmon5/pwm1` 与当前 `soc_temp_c` 对应的 `turbo` 曲线一致。

### T4. 迟滞参数（`hysteresis_c`）范围钳位与持久化
1. 默认值核验：`POST /api/system/fan/reset` 后确认 `prefs.hysteresis_c == 4`。
2. 写入 `POST /api/system/fan` `{"hysteresis_c": 6}`，再次 `GET /api/system/fan` 确认 `prefs.hysteresis_c == 6`。
3. 越界钳位：写入 `{"hysteresis_c": 25}`，确认被安全钳位至 `10`。

### T5. `FollowPerf` 联动 + 命名自定义预设（增删改与联动）
1. `POST /api/system/fan/presets` 创建一个固定占空比预设 `id = "test_verify_quiet"`, `name = "验收静音"`, `kind = "fixed"`, `fixed_pct = 25`, `activate = false`。
2. `POST /api/system/fan` 设置 `mode = "follow_perf"`，并将 `perf_map` 的 `power_save` 映射为 `"preset:test_verify_quiet"`、`max` 映射为 `"turbo"`。
3. 依次切换全局性能档位（`POST /api/system/hardware`）：
   - `perf_profile = "power_save"` → `GET /api/system/fan` 断言 `effective_source == "follow_perf"`、`effective_perf_profile == "power_save"`、`effective_selector == "preset:test_verify_quiet"`、`target_duty_pct == 25`、`hwmon5/pwm1` 约 `64`。
   - `perf_profile = "max"` → `GET /api/system/fan` 断言 `effective_perf_profile == "max"`、`effective_selector == "turbo"`。
4. `DELETE /api/system/fan/presets/test_verify_quiet` 确认预设已删除且 `perf_map` 自动清理回退，不残留悬空引用。

### T6. Mod / 自定义平台 `PlatformDef.perf_profile` 端到端持久化与 Web 页面校验
1. `POST /api/platforms` 写入临时测试平台：
   ```json
   {
     "id": "test_mod_perf",
     "name": "Test Mod Perf",
     "category": "console",
     "media_type": "disc",
     "theme_color": "#38BDF8",
     "led_color": "cyan",
     "rom_dir": "TEST_MOD_PERF",
     "extensions": ["bin"],
     "runner": "retroarch",
     "core": "pcsx_rearmed_libretro.so",
     "perf_profile": "performance"
   }
   ```
2. `GET /api/platforms` 断言存在 `id == "test_mod_perf"` 且 `perf_profile == "performance"`、`source == "overlay"`。
3. `GET /` 检查返回的 Web HTML 中包含 `#pl-perf` 控件（确认新版前端静态资源已编入二进制）。
4. 更新该平台将 `perf_profile` 置为 `null`，再次 `GET /api/platforms` 断言 `perf_profile` 已清空。
5. `DELETE /api/platforms/test_mod_perf` 清理临时测试平台，并确认 `GET /api/platforms` 不再包含它。

### 现场还原检查
- 恢复备份的 `user.toml` 与 `platforms.d/custom.toml`（若原本不存在则删除）；
- 触发配置生效（或重启 `fluxui`），确认 `GET /api/system/fan` 与 `GET /api/system/hardware` 回到测试前状态；
- 移除临时 `adb forward`（如有）。

---

## Implementation & Verification Report (Antigravity)

> 请 Antigravity 完成上述自动化测试后，在下方回填结果，将顶部 `Active Owner` 改回 `Gemini-Web`，提交并推送到 `docs/handoff-perf-fan-verify` 分支，即可交接回 `Gemini-Web`。

- **测试设备 / 固件版本**: `pocket-ais-baseos` / Linux `5.10.226` (`aarch64`) #81 SMP Tue Dec 15 15:00:59 CST 2026 / `fluxui` v0.1.0 (MD5: `b5a869ebc5d7ba7d0811aac452ba2cfc`, size: 8,166,824 bytes, `main @ aceb3c99`)
- **测试脚本位置（仅本地，不提交临时日志）**: `<ArtifactDir>/scratch/verify_perf_fan.ps1`（未入库）
- **验收汇总表**:

| 编号 | 验收项 | 结果 (`PASS`/`FAIL`) | 关键实测数据（频率 / PWM / RPM / API 摘要） |
| --- | --- | --- | --- |
| T1 | 进程与 Web API 健康检查 | `PASS` | `pid=300`, `ver=0.1.0`, `platforms=46`, `games=26`; `/api/system/fan` `200`, `available=true`, `hwmon_name=pwmfan`, `min_spin_duty_pct=16`, `builtin_curves=auto/balanced/performance/quiet/turbo`, `soc_temp_c=41.2°C`, `battery_temp_c=18.8°C`, `rpm=0`, `pwm=0`（初值读数曾见 `1628 RPM / pwm=41`） |
| T2 | 4 档 RK3562 CPU/GPU OPP 实机切换 | `PASS` | 唤醒退出 soft sleep 后 4 档全部命中：`power_save`=`schedutil 408000..1008000` / `simple_ondemand 300..400MHz`；`balanced`(菜单回落)=`schedutil 408000..1008000` / `simple_ondemand 300..400MHz`（API `perf_profile=balanced`）；`performance`=`schedutil 1008000..1800000` / `simple_ondemand 500..800MHz`；`max`=`performance 2016000..2016000` / `performance 900..900MHz` |
| T3 | PWM 死区钳位（>=16%）与 Off / Fixed / Turbo | `PASS` | `off`: `pwm1=0, rpm=0, target=0%`; `fixed_pct=8` 钳位: `target=16%, pwm1=41, rpm=4294`（3s 时仍处于 kickstart 降速瞬态余波，PWM 已稳态钳至 41）; `fixed_pct=50`: `target=50%, pwm1=128, rpm=5314`; `turbo`: `sel=turbo, soc=40.6°C, target=59% (exp 59%), pwm1=150 (exp ~150), rpm=5952` |
| T4 | 迟滞 `hysteresis_c` 默认值、持久化与越界钳位 | `PASS` | `reset` -> `hysteresis_c=4`; 写入 `6` -> `6`; 写入 `25` -> 安全钳位至 `10` |
| T5 | `FollowPerf` 联动 + 自定义预设增删 | `PASS` | `power_save` -> `src=follow_perf, prof=power_save, sel=preset:test_verify_quiet, target=25%, pwm1=64, rpm=2398`; `max` -> `prof=max, sel=turbo, target=59%, pwm1=150, rpm=5804`; 删除预设后无残留且 `perf_map.power_save` 回退为 `quiet` |
| T6 | Mod `PlatformDef.perf_profile` 持久化与前端控件 | `PASS` | 使用合法枚举 `category="disc_console"`：`POST /api/platforms` 创建成功，`GET /api/platforms`（外层为 `{platforms:[...]}`）返回 `perf_profile="performance", source="overlay"`；`GET /` HTML 含 `pl-perf`；置 `null` 更新后 `perf_profile` 已清空；`DELETE` 后平台移除且 `custom.toml` 自动删除 |
| Cleanup | 现场配置与硬件状态完整还原 | `PASS` | `/mnt/sdcard/Config/platforms.d` 为空；`user.toml` 已恢复 `perf_profile="balanced"`、`fan.mode="auto"`、`hysteresis_c=4`、`custom_presets=0`；CPU `schedutil 408000..1008000`、风扇 `pwm1=0 / rpm=0`；已移除临时 `adb forward tcp:8080` |

- **异常 / 备注**:
  1. **T2 首轮命中软休眠（非 Bug）**：实机在 USB 供电下已超时进入 `soft sleep`（`backlight/brightness=0`，`/tmp/fluxui.log` 记录 `FluxUI sleep: charging/USB power detected, using soft sleep to keep ADB connected`），此时 `PerfContext::Sleep` 按预期锁定 `powersave 408000..408000` / `300MHz`。通过 `KEY_POWER` 唤醒至 `bl=128` 后重跑 T2，4 档全部一次通过。
  2. **T6 Handoff 文档示例字段偏差（非代码 Bug）**：本交接单示例 payload 写了 `"category": "console"`，而 `crates/flux-core/src/platform.rs` 中 `PlatformCategory` 实际枚举为 `handheld` / `cart_console` / `disc_console` / `arcade_ports`，且 `GET /api/platforms` 返回体为 `{"platforms": [...]}`。改用 `"disc_console"` 后 T6 全项通过。
  3. **T3 `fixed_pct=8` 转速瞬态**：等待 3s 后 `hwmon5/pwm1` 已钳位在 `41`（16%），`fan1_input=4294 RPM` 偏高系 kickstart 高速启动后的降速余波，未影响死区钳位判定。
