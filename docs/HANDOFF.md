# FluxUI Handoff — 摇杆灯关机去跳白与 Pocket AIS 原生硬件呼吸（PR #61）

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/led-hardware-breath-and-shutdown-fix` (based on `main` @ `75152a2`)
- **PR**: https://github.com/dengzhan007/FluxUI/pull/61
- **Review / Merge Owner**: `Gemini-Web`（PR 仅在用户明确批准后合并）
- **关联上游仓库**: `dengzhan007/BaseOS-MultiFrontend-PocketAIS`（`src/baseos-ledd.c`、`overlay/usr/share/baseos/power-quiesce.sh`）

---

## 1. Execution Report（Antigravity）

- **Patch 校验**: `fluxui-led-hardware-breath-and-shutdown-fix.patch`（`24348 bytes`，SHA-256 `d4937eed161f9d30b10c99cf9d72169a5820fb953a74ccf8f7d1bba54c967a2a`）校验通过，已合入 9 个文件（`+143 / -12`），提交 `0307d94`。
- **CI Run**: [`50984721926`](https://github.com/dengzhan007/FluxUI/actions/runs/50984721926) 双绿
  - `Host Check & Test`: 44s 通过
  - `Build Pocket AIS (aarch64)`: 2m11s 通过
- **实机部署**: `tools/adb-update.ps1 -RunId 50984721926 -TargetDir /mnt/sdcard/Frontends/fluxui`
  - 67 files pushed，SHA-256 `7390456d17629a864aee4728f89067a88a5dca1c95c52ec57a351745f083a04a`
  - 全程未推送 `main`，未写入 `/dev/mmcblk0` 或 U-Boot。

### 本地与自动化验证汇总

| 项目 | 状态 | 实测结果 |
|---|---|---|
| `git diff --stat` | PASS | 9 个文件（`+143 / -12`） |
| `sh -n packaging/baseos/launch.sh` | PASS | Git 索引为 `i/lf`，WSL `dash` 按 LF 检查通过（Windows 工作区因 `core.autocrlf=true` 为 CRLF） |
| WSL `cargo check --workspace` | PASS | Ubuntu 24.04（`gcc 13.3.0`）通过，无新增警告（原有 `flux-audio` 2 条、`flux-app` 15 条 dead_code） |
| WSL `cargo test -p flux-led -p flux-mod -p flux-web` | PASS | `flux-led` 2/2、`flux-mod` 26/26、`flux-web` 30/30 |
| 固件枚举对齐（Pocket AIS） | PASS | 实机 `/usr/sbin/baseos-led`（`17..=24`）与 `/usr/sbin/baseos-ledd` 均包含 `breath_g/b/r/c/y/m/w`、`rainbow`、`breath` |
| `launch.sh` 关机守卫 | PASS | 实机第 42 行已包含 `if [ ! -e /run/baseos-shutting-down ] && [ -x /usr/sbin/baseos-led ]; then` |
| WebUI API 实测（`adb forward`） | PASS | 首页含 `hw-led-effect`；`POST /api/system/hardware` 切换 `breath → rainbow → rainbow_breath → solid` 均立即返回并写入 `user.toml`（测毕已清理 forward） |

### 实机目视验收反馈（用户实测）

| 验收项 | 状态 | 用户实测反馈 |
|---|---|---|
| **P0 关机/重启去跳白** | PARTIAL | **已不跳白**；但熄灭是**阶梯熄灭**，不是无级呼吸渐灭 |
| **P0 硬件无级呼吸 / 开机过渡** | PARTIAL | 开机颜色正确，但仍是**阶梯熄灭与阶梯点亮**；设为「硬件呼吸」时，开机**先亮起前端色再闪一下才开始呼吸** |
| **P1 WebUI 联调** | PASS | 正常 |
| **回归（模拟器启动等）** | PASS | 模拟器正常 |

- **用户期望目标**：
  - 关机/重启：由当前色平滑**呼吸渐灭**至全灭（而非 4 档亮度阶梯熄灭）。
  - 开机：白色**呼吸熄灭** → 随后**呼吸点亮**到前端色；若前端设定本身是**硬件呼吸**，则**顺畅衔接，零闪烁、零二次切换**。

---

## 2. 根因定位（已核对 `BaseOS-MultiFrontend-PocketAIS` 源码与实机脚本）

**三个视觉缺陷的根因全部位于 BaseOS 系统层守护进程 `dengzhan007/BaseOS-MultiFrontend-PocketAIS`，而非 `FluxUI` PR #61 逻辑：**

1. **关机/重启「阶梯熄灭」**：
   - `src/baseos-ledd.c:301-322` `led_fade_out_and_power_off()`：
     - 当前若为原生呼吸模式（`17..24`），会先强行切回静态底色（`mode_to_static_base`）并 `usleep(80000)`；
     - 随后软件循环把硬件仅有的 4 档离散亮度 `bri 4 → 3 → 2 → 1`（每档 `90ms`）往下切，肉眼必然看到阶梯熄灭。
   - `overlay/usr/share/baseos/power-quiesce.sh`：
     - 启动 `baseos-led stop &` 后仅等待 **`0.6s`**（`led_wait -lt 6`, `sleep 0.1`）就强写 `/sys/kernel/debug/regulator/vcc-led/enable = 0`，若后续改用 MCU 原生呼吸渐灭，0.6s 极可能半路被硬断电。
2. **开机「阶梯熄灭与阶梯点亮」**：
   - `src/baseos-ledd.c:522-533` `BOOT_FX_FADE_OUT_WHITE`：软件循环 `bri 3 → 2 → 1 → MODE_OFF`（每档 `90ms`）。
   - `src/baseos-ledd.c:546-562` `BOOT_FX_FADE_IN_TARGET`：软件循环 `base_mode`（静态色）`bri 1 → 2 → 3 → target_bri`（每档 `90ms`）。
3. **设为「硬件呼吸」时开机「先亮起前端色再闪一下才开始呼吸」**：
   - `src/baseos-ledd.c:549-560`：
     ```c
     int base_mode = mode_to_static_base(target_mode);
     if (ctx->boot_fx_step <= target_bri) {
         led_set_mode_bri(ctx, base_mode, ctx->boot_fx_step, ...);
         ...
     } else {
         if (target_mode != base_mode) {
             led_set_mode_bri(ctx, target_mode, target_bri, 3, true);
         }
         ctx->boot_fx_state = BOOT_FX_NONE;
     }
     ```
     在最后一步才由静态 `base_mode` 切到原生呼吸 `target_mode`（`17..24`），MCU 重置呼吸相位，肉眼必然先看到静态前端色亮起再闪一下才开始呼吸。

### FluxUI 侧次要备注
- `crates/flux-app/src/ui/mod.rs:415-418` 启动时先调用 `led.set_user_brightness(...)` 再调用 `led.set_enabled(...)`，会重复发两次相同的 `bri <n>`（无视觉副作用，但后续可顺手合并）。
- 实机 `/usr/sbin/baseos-led status` 读取的是静态 `/data/led.conf`（固定输出 `MODE=white BRI=4`），不反映 `baseos-ledd` 运行时状态。
- 实机 rootfs `/` 为 `/dev/root`（`ext4`，TF 卡 `/dev/mmcblk1p2`，`114.5M` 可用），后续调试更新 `baseos-ledd` 无需触碰内部 eMMC `/dev/mmcblk0`。

---

## 3. Open Questions & 建议下一步（供 `Gemini-Web` 架构拍板）

1. **是否按两阶段推进**：
   - **PR #61（FluxUI）**：已实现关机去跳白、原生硬件呼吸选项、WebUI 联调与持久化（WebUI / 模拟器 / 去跳白均已实测通过），可由上游决定先行审阅合并或顺手清理重复 `bri` 发送。
   - **BaseOS 新任务（`BaseOS-MultiFrontend-PocketAIS`）**：改造 `src/baseos-ledd.c` 与 `overlay/usr/share/baseos/power-quiesce.sh`，改用 MCU 原生呼吸模式（`17..24`）驱动开机/关机过渡：
     - 关机/重启：常亮色 → `static_to_breath(cur_mode)` 无级渐灭至波谷后 `MODE_OFF` + 断电；已是呼吸模式则不再切回静态底色；同步放宽 `power-quiesce.sh` 的 `led_wait`（仍在 8s failsafe 看门狗内）。
     - 开机：`white` → `breath_w` 无级渐灭至波谷 → 切 `breath_<前端色>` 无级渐亮；若目标本身为呼吸模式（`17..24`）则**不再二次切换**直接衔接；若目标为常亮（`1..7`）则在波峰切回静态色。
2. **需要上游安排一次实机目视时序标定（确定 `T_down` / `T_up` 毫秒数）**：
   - 由于 Agent 无法目视灯珠，派单修改 `baseos-ledd.c` 前建议用户跑下面单行命令并回报 2 个观察值：
     ```powershell
     adb shell 'baseos-ledd --send "mode white"; baseos-ledd --send "bri 4"; sleep 1; echo GO_BREATH_W; baseos-ledd --send "mode breath_w"; sleep 4; echo GO_OFF; baseos-ledd --send "mode off"; sleep 0.5; echo GO_BREATH_G; baseos-ledd --send "mode breath_g"; sleep 4; baseos-ledd --send "mode green"'
     ```
     - `GO_BREATH_W` 瞬间：`white → breath_w` 是从最亮往暗呼吸，还是从暗重新起亮？到达波谷（熄灭）耗时约多少毫秒？
     - `GO_BREATH_G` 瞬间：`off → breath_g` 是从暗平滑渐亮，还是先亮再暗？到达波峰（最亮）耗时约多少毫秒？
3. **待上游确认边界**：
   - `rainbow`（模式 `8`）开机过渡建议：从波谷先走 `breath`（`24`）还是直接切 `rainbow`（`8`）？
   - 关机 `power-quiesce.sh` 的 `led_wait` 上限建议（如 `2.0s` / `2.5s`）？
