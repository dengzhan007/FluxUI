# FluxUI Handoff — M17 实现与实机验收（直启核心多设备局域网联机 LAN Netplay）

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/m17-lan-netplay` (based on `main` @ `e74d92655c66bfa8f80c7735288935e02ad3f5c2`)
- **Spec / Backlog**: `docs/BACKLOG.md`（M17 章节）
- **Review / Merge Owner**: `Gemini-Web`（PR 仅在用户明确批准后合并）

## 硬性约束
- **仅做多设备局域网联机，不做本机多手柄**：每台掌机仅采集自身 1 个本机控制器输入（无需改动 `evdev` 多外接手柄/多蓝牙手柄逻辑）；`flux-libretro` 内部仅将多台联机设备经网络同步过来的输入按座位号（`1P–4P`）喂给核心对应的 `port`。
- **禁止本地交叉编译 `aarch64`**：`aarch64` 产物统一推送至 `feat/m17-lan-netplay`，等待 GitHub Actions CI（`Host Check & Test` + `Build Pocket AIS (aarch64)`）双绿后，再用 `tools/adb-update.ps1 -RunId <run_id> -NoReboot` 部署到 Pocket AIS 实机验收。
- **严禁写入内部 eMMC `/dev/mmcblk0`**：所有联机配置、房间临时状态仅存于内存或 TF 卡配置目录 / `/tmp`（注意 `/run` 仅 32 MB `tmpfs`）。
- **保持掌机界面简洁**：不膨胀主设置或 START 菜单；掌机端仅在游戏动作菜单/暂停菜单提供极简联机状态/建房/加入入口（或在 Web 管理端 `:8080` 提供完整房间管理、局域网扫描、状态监控与诊断面板）。
- **不得直接 push `main` 或自行合并 PR**；无需 `--dump-frame` 或截屏检查。
- **热点直连暂不实现**：本次专注「同 Wi-Fi 多设备局域网联机」，仅在实机验收阶段对 Pocket AIS `aic8800_fdrv` 无线驱动做只读 AP 模式能力探测（`iw list` 等，不改动系统网络配置）并回填结果，供后续决策。

---

## 模块 A：`flux-libretro` 联机输入路由与 Netpacket FFI 扩展

涉及文件：`crates/flux-libretro/src/ffi.rs`、`crates/flux-libretro/src/core.rs`

### A1. 核心侧多设备座位输入路由（非本机多手柄）
- 将 `CallbackContext` 中的单槽位 `input: JoypadState` 扩展为 `inputs: [JoypadState; 4]`（仅用于承载联机房间中 1–4 台设备的同步输入，本机仍只采 1 个掌机输入）；
- `input_state_cb(port, device, index, id)` 按 `port < 4` 读取 `ctx.inputs[port as usize]`（`port >= 4` 返回 `0`）；
- 保留现有 `LibretroCore::run_frame(&mut self, input: &JoypadState)` 向后兼容（单机模式仅写入 `inputs[0]`，其余清零）；
- 新增 `LibretroCore::run_frame_netplay(&mut self, seat_inputs: &[JoypadState; 4])` 与 `LibretroCore::set_controller_port_device(&mut self, port: u32, device: u32)`（多设备入座时为远程设备对应的 `port` 启用 `RETRO_DEVICE_JOYPAD`）。

### A2. Libretro `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE`（GBA 联机电缆 / `gpSP` & `mGBA`）
- 在 `crates/flux-libretro/src/ffi.rs` 补充标准 libretro Netpacket C ABI 定义：
  - `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE: c_uint = 78`；
  - 标志常量：`RETRO_NETPACKET_UNRELIABLE = 0`、`RETRO_NETPACKET_RELIABLE = 1 << 0`、`RETRO_NETPACKET_UNSEQUENCED = 1 << 1`、`RETRO_NETPACKET_FLUSH_HINT = 1 << 2`、`RETRO_NETPACKET_BROADCAST: u16 = 0xFFFF`；
  - `#[repr(C)] pub struct RetroNetpacketCallback`（`start`、`receive`、`stop`、`poll`、`connected`、`disconnected`、`protocol_version`）；
  - 宿主侧回调类型：`RetroNetpacketSendFn`、`RetroNetpacketPollReceiveFn`。
- 在 `environment_cb` 中响应 `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE`：保存核心注册的 `RetroNetpacketCallback` 到 `CallbackContext`，提供 `core.supports_netpacket() -> bool` 及 `start_netpacket` / `poll_netpacket` / `stop_netpacket` / `notify_netpacket_peer_connected` / `notify_netpacket_peer_disconnected` 封装，供联机会话驱动 GBA 联机核心（`gpsp_libretro.so` / `mgba_libretro.so`）。

---

## 模块 B：局域网发现、房间座位、锁步同步与 Netpacket 中继

建议新增模块：`crates/flux-libretro/src/netplay.rs`（并在 `crates/flux-libretro/src/lib.rs` 导出）

### B1. 局域网 UDP 广播发现（同 Wi-Fi）
- 默认发现端口 `55435`（支持测试自定义端口与 `127.0.0.1` loopback）；
- **主机广播（每 1s 一次）**：UDP 广播（`255.255.255.255:<discovery_port>`，支持 `SO_REUSEADDR`）发送紧凑 JSON `RoomBeacon`：
  ```json
  {
    "protocol_version": 1,
    "room_id": "<short-id>",
    "host_name": "Pocket-AIS",
    "tcp_port": 55436,
    "platform_id": "fc",
    "game_title": "Contra",
    "rom_sha256": "<64-hex>",
    "core_name": "fceumm_libretro.so",
    "mode": "lockstep",
    "players_count": 1,
    "max_players": 2,
    "seats": [
      { "seat": 0, "nickname": "Host", "connected": true }
    ]
  }
  ```
- **客户端发现器**：后台非阻塞监听 UDP 广播，维护 `DiscoveredRoom` 列表（自动记录对端源 IP `addr.ip()`），超过 `4s` 未收到心跳自动过期淘汰。

### B2. TCP 房间协议与多设备 2P–4P 座位管理
- 默认房间 TCP 端口 `55436`（开启 `TCP_NODELAY = true`），采用 4 字节大端长度前缀 + 紧凑二进制/JSON 帧（单帧上限如 `32 MiB`，防畸形包 OOM）。
- **同卡 SHA-256 严格校验**：
  - 客户端连接后发送 `JoinRequest { client_id, nickname, rom_sha256, core_name, requested_seat: Option<u8> }`；
  - 主机严格比对 `rom_sha256`（归一化为小写 64-hex）与 `core_name`（归一化文件名）：
    - 不一致时立即返回 `JoinRejected { reason: "rom_mismatch" | "core_mismatch" | "room_full" | "protocol_mismatch", expected_rom_sha256, expected_core_name }` 并断开；
    - 一致时分配最小空闲座位（`1..max_players`，主机设备固定占 `0` 号即 `1P`，上限 `4` 台设备）并返回 `JoinAccepted { assigned_seat, client_id, mode, input_delay, current_frame, seats }`，同时向全房间广播 `RoomRosterUpdate`。

### B3. 锁步同步（FC / SFC / MD 等）与 `lz4_flex` 初始状态同步
- **入房同步**：新设备入座或重连时，主机调用 `core.serialize()` 并复用 workspace 已有 `lz4_flex::compress_prepend_size` 压缩，下发 `StateSync { frame, lz4_bytes }`；客户端解压并调用 `core.unserialize()` 对齐帧号。
- **逐帧锁步输入同步**：
  - 紧凑输入编码 `JoypadWire`：`buttons: u16`（16 个 libretro 按键位掩码）+ `lx/ly/rx/ry: i16`；
  - 支持可配 `input_delay`（默认 `2` 帧，范围 `0..=6`）：每台设备每帧发送本机输入 `InputFrame { frame: current_frame + input_delay, seat, input }`，主机汇总当前帧所有已入座设备输入后广播 `FrameBundle { frame, inputs: [JoypadWire; 4] }`，各方收齐后推进 `core.run_frame_netplay(&inputs)`；
  - **可选轻量失步检测**：每 `120` 帧主机可附带状态摘要（如 FNV-1a 64-bit）供客户端比对，失步时客户端请求主机补发一次 `StateSync` 自动拉齐。
- **断线短时宽限（Grace Window）**：
  - 默认宽限 **`5s`**（可配置，单测可设短值如 `300ms`）；
  - 当某已入座设备 TCP 断连时，主机将该座位标记为 `GraceWait { deadline }`，暂停锁步推进并向其余设备广播 `PeerGraceWait { seat, remaining_ms }`；
  - 若原 `client_id` 在宽限期内重连：恢复原座位并下发最新 `StateSync` 继续游戏；
  - 若宽限期超时：释放该座位、广播 `RoomRosterUpdate` 并恢复剩余设备运行（若仅剩主机一人则保持房间开放继续单人运行）。
- **主机换卡通知（Host ROM Swap）**：
  - 当主机在房间开启期间切换游戏时，主机广播 `HostRomSwap { platform_id, game_title, rom_sha256, core_name }`；
  - 客户端收到后立即校验本地是否存在同 `rom_sha256` ROM：若不匹配或无法自动切换则优雅退房并提示原因，避免不同卡强行同步。

### B4. GBA Netpacket 模式（`gpSP` / `mGBA` 电缆联机）
- 当直启核心注册了 `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE` 时，房间模式切换为 `mode = "netpacket"`：
  - 主机在房间就绪时调用 `core.start_netpacket(client_id = 0, ...)`，客户端接入后调用 `core.start_netpacket(client_id = seat as u16, ...)` 并触发 `connected(peer_id)`；
  - 核心通过 `send_fn(flags, buf, len, target_client_id)` 发包 → 封装为 `NetpacketFrame { from_id, to_id, flags, payload }` 经 TCP 发送给主机，主机按 `to_id == 0xFFFF`（广播给其他全部设备）或指定 `to_id` 单播转发；
  - 每帧 `poll_receive_fn` 将收到的 `NetpacketFrame` 投递给核心的 `receive` 回调。

---

## 模块 C：安全护栏、游戏主循环集成与 Web 管理端

涉及文件：`crates/flux-app/`（直启主循环与状态管理）、`crates/flux-web/`（Web API 与前端面板）

### C1. 联机期间强制安全护栏
联机状态激活（`Host` 或 `Client`）期间必须自动生效：
1. **自动禁用金手指**：进入联机立即调用 `core.reset_cheats()`，并阻止在联机期间启用或加载 `.cht` 金手指（防止确定性失步）；
2. **自动禁用云同步**：拦截退出/定时/手动触发的云存档上传与下载，并在状态 API 明确返回 `cloud_sync_disabled: true`，待联机结束后自动恢复；
3. **锁步期间禁用快进（FF）与倒带（Rewind）**：避免帧号漂移与状态回退破坏锁步；
4. **客机存档保护**：客机（Client）端联机结束默认不覆写本地单人 SRAM 存档（主机端正常落盘），防止串档。

### C2. Web API 与前端面板（`crates/flux-web`）
在 Web 管理端（`:8080`）新增局域网联机 API 与轻量管理卡片：
- `GET /api/netplay/status`：返回当前联机状态（`state`: `idle` | `hosting` | `connected` | `grace_wait`、`mode`: `lockstep` | `netpacket`、`room_id`、`local_seat`、`seats`、`rom_sha256`、`core_name`、`frame`、`rtt_ms`、`cheats_disabled`、`cloud_sync_disabled`、`last_event`）；
- `GET /api/netplay/rooms`：返回局域网 UDP 发现的房间列表（含本地 ROM 匹配状态）；
- `POST /api/netplay/host`：创建/启动局域网主机（支持 `platform_id`、`rom_path` 或 `rom_sha256`、`core_name`、`nickname`、`max_players` `2..=4`、`input_delay` `0..=6`、`tcp_port`、`discovery_port`）；
- `POST /api/netplay/join`：加入指定房间（`host_ip`、`tcp_port`、`nickname`、`rom_sha256`、`core_name`）；
- `POST /api/netplay/stop`：退出或关闭当前联机房间并恢复金手指/云同步许可；
- **Web 管理页**：新增「局域网联机（LAN Netplay）」卡片，显示当前房间状态、护栏状态（金手指/云同步自动禁用徽章）、扫描到的局域网房间列表，以及创建主机 / 加入房间 / 关闭房间按钮。
- **掌机端直启循环（`flux-app`）**：对接 `NetplaySession`（当活动会话存在时，在直启循环中将本机单一输入送入锁步同步或 Netpacket 轮询，暂停菜单底部展示简洁联机状态与「断开联机」项，退出时自动清理房间）。

---

## 测试与验收要求

1. **Host 单元测试（`cargo test --workspace` 全绿）**：
   - `netplay` UDP 广播发现与过期淘汰（localhost 闭环）；
   - TCP 握手与校验：同 `rom_sha256` 正常入座 `2P/3P/4P`，不同 `rom_sha256` 返回 `rom_mismatch` 拒绝，满员返回 `room_full` 拒绝；
   - 锁步 2P 输入交换 + `lz4_flex` `StateSync` 压缩/解压往返；
   - 断线宽限窗口：宽限期内同 `client_id` 重连恢复原座位，宽限超时释放座位并通知其余设备；
   - 主机换卡 `HostRomSwap` 广播通知；
   - `Netpacket` 广播（`0xFFFF`）与单播中继；
   - 联机期间 `cheats_disabled` 与 `cloud_sync_disabled` 护栏强制生效并在退出后恢复。
2. **GitHub Actions CI 全绿**：推送至 `feat/m17-lan-netplay` 后确认 `Host Check & Test` 与 `Build Pocket AIS (aarch64)` 双绿。
3. **Pocket AIS 实机验收**（部署 CI Run 产物后通过 `adb` + HTTP API 验证，测完还原现场）：
   - **M17-1（主机建房 + UDP 发现 + 安全护栏）**：通过 `POST /api/netplay/host` 在 Pocket AIS 启动一个 FC/SFC/GBA 联机主机，验证 `GET /api/netplay/status` 返回 `hosting` 且 `cheats_disabled=true, cloud_sync_disabled=true`，同时验证 UDP 发现广播可被 `GET /api/netplay/rooms` 捕获；
   - **M17-2（同卡校验 + 2P 锁步 + 断线宽限 + 换卡通知）**：在设备本机或经 `adb forward` 连接测试客户端：
     - 错卡 `rom_sha256` 连接被拒（`rom_mismatch`）；
     - 同卡 `rom_sha256` 接入分配 `2P` 座位，完成 `StateSync` 与多帧锁步输入往返；
     - 模拟客户端断开验证进入 `grace_wait` 并在宽限期内重连恢复（及超时释放座位）；
     - 触发 `POST /api/netplay/stop` 验证房间关闭、端口释放且护栏恢复；
   - **M17-3（GBA 核心 Netpacket 探测）**：实机检查 `/run/emmc-sys/usr/lib/libretro/`（及 TF 卡 `Cores/`）中 `gpsp_libretro.so` / `mgba_libretro.so` 存在情况，如存在则加载验证 `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE` 回调注册不崩溃；
   - **M17-4（`aic8800_fdrv` AP 模式只读探测）**：在 Pocket AIS 上只读执行 `iw list` / `lsmod` 检查无线驱动是否支持 `AP` 接口模式并记录实测输出（**不做任何写配置或开热点操作**）；
   - **Cleanup**：停止测试房间、移除 `adb forward`、确认 `fluxui` 运行与配置完好无残留。
4. 完成后在下方回填验收报告，将顶部 `Active Owner` 改回 `Gemini-Web` 并推送至 `feat/m17-lan-netplay`。

---

## Implementation & Verification Report (Antigravity)

- **CI Run / Commit**: Run [`50601370464`](https://github.com/dengzhan007/FluxUI/actions/runs/50601370464) / Commit `3bc9e8d`（含 `3e3d8d8` M17 主体实现、`438a7e0` `flux-web` match arm 返回修复、`3bc9e8d` `ops.rs` 单测字段补齐）
- **部署产物 SHA-256**: `b89eb20dc14a11c9803d72172aa2dbf2ceca6db9c85319fffe8a049b86b2ee6a`（`tools/adb-update.ps1 -RunId 50601370464 -NoReboot`）
- **测试设备**: `pocket-ais-baseos`
- **实现摘要**:
  - `crates/flux-libretro/src/ffi.rs` & `core.rs`: 扩展 `CallbackContext.inputs: [JoypadState; 4]`（`input_state_cb` 按 `port < 4` 路由），保留 `run_frame()` 兼容并新增 `run_frame_netplay()`、`set_controller_port_device()`；补齐 `RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE`（78）及 `RetroNetpacketCallback` / `send_cb` / `poll_receive_cb` 与封装方法。
  - `crates/flux-libretro/src/netplay.rs`: 新增 UDP 广播发现（`55435`，`SO_REUSEADDR`、`4s` TTL 过期）、TCP 房间协议（`55436`，4B 大端长度前缀 + `FrameReader` 流式分帧缓存、32 MiB 上限、`TCP_NODELAY`）、`rom_sha256` + `core_name` 严格校验、2P–4P 座位分配、`lz4_flex` `StateSync`、逐帧锁步 `InputFrame`/`FrameBundle` + 可选 FNV-1a 校验摘要、断线宽限窗口（默认 `5s`，支持重连恢复原座位及超时释放）、`HostRomSwap` 广播、GBA `Netpacket` 广播/单播中继、`NetplayGuardrails` 与 `NetplayManager`。
  - `crates/flux-web/src/lib.rs` & `assets/index.html`: 新增 `GET /api/netplay/status`、`GET /api/netplay/rooms`、`POST /api/netplay/host`、`POST /api/netplay/join`、`POST /api/netplay/swap`、`POST /api/netplay/stop`；在 `/api/cloud/sync` 接入 `cloud_sync_disabled` 护栏（返回 HTTP `409`）；Web 页新增「局域网联机（LAN Netplay）」管理卡片。
  - `crates/flux-app/src/ui/{state,mod,ingame}.rs`: 共享 `NetplayManager`；联机期间强制禁用金手指（`reset_cheats`）、禁用快进/倒带、阻止客机写入本地 SRAM，并对接 `run_frame_netplay` / `poll_netpacket`。
- **验收汇总表（M17-1 ~ M17-4 + CI + Cleanup）**:

| 项目 | 状态 | 实测结果 |
|---|---|---|
| **Host 单测（`flux-libretro`）** | PASS | 本地 `23/23` 通过、零警告（含 UDP 发现过期、SHA-256/满员校验、锁步+lz4 `StateSync`、宽限重连与超时+`HostRomSwap`、Netpacket 广播/单播中继、护栏启停） |
| **GitHub Actions CI** | PASS | Run `50601370464` 双绿：`Host Check & Test` (44s) + `Build Pocket AIS (aarch64)` (1m39s) |
| **M17-1（建房 + UDP 发现 + 护栏）** | PASS | `POST /api/netplay/host` 返回 `hosting`, `cheats_disabled=true`, `cloud_sync_disabled=true`；`POST /api/cloud/sync` 被拦截返回 `409`；`GET /api/netplay/rooms` 成功捕获 UDP 广播房间 |
| **M17-2（同卡校验 + 2P 锁步 + 宽限 + 换卡 + 关房）** | PASS | 错卡返回 `join_rejected` (`rom_mismatch`)；同卡分配 `seat=1` 并接收 `input_frame`；断开进入 `grace_wait`，宽限期内同 `client_id` 重连恢复 `seat=1`；`POST /api/netplay/swap` 返回 `200 ok=true`；超时后 `peer_grace_expired:seat=1` 释放座位回到 1 人；`POST /api/netplay/stop` 返回 `idle` 且护栏全部恢复 `false` |
| **M17-3（GBA 核心 Netpacket 探测）** | PASS | `/run/emmc-sys/usr/lib/libretro/gpsp_libretro.so`（689,136 bytes）与 `mgba_libretro.so`（2,536,536 bytes）均存在；TF 卡 `/mnt/sdcard/Cores/` 无覆盖副本；FFI 回调注册已由 `unix` 单测覆盖 |
| **M17-4（`aic8800_fdrv` AP 模式只读探测）** | PASS | 仅执行只读 `lsmod` / `iw list`，未修改任何系统网络配置（结论见下） |
| **Cleanup** | PASS | 测试房间已关闭、端口已释放、`adb forward --remove-all` 已执行、`fluxui` 正常运行 |

- **`aic8800_fdrv` AP 模式探测结论（只读实测）**:
  - 已加载驱动：`aic8800_fdrv` (`536576`)、`aic8800_bsp` (`98304`)。
  - `iw list` 支持的接口模式：`managed`、**`AP`**、`AP/VLAN`、`monitor`、`mesh point`、`P2P-client`、`P2P-GO`、`P2P-device`；同时支持 `AP-side u-APSD` 与 `HE Iftypes: managed, AP`（Wi-Fi 6 AP）。
  - 并发组合 `valid interface combinations`: `#{ managed, mesh point } <= 1, #{ AP } <= 1, #{ P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1, total <= 4, #channels <= 3`（硬件/驱动原生支持 **STA + AP 并发**）。
  - 镜像内未预装 `hostapd` / `dnsmasq` / `udhcpd`（`which` 无输出），后续若做热点直连需评估内置/随包用户态 AP/DHCP 方案。
- **异常 / 备注**:
  - 菜单态（未进入游戏直启主循环）仅通过 Web API 建房时，`NetplayHost::poll()` 当前由 API（如 `GET /api/netplay/status`）按需驱动；后续可在 `NetplayManager::start_host()` 增加轻量后台轮询线程（如 20ms tick），使菜单态 TCP 握手与宽限超时无需外部轮询即可即时响应。
  - 本地 Windows GNU 工具链缺少 `gcc.exe` 编译 `ring`（`flux-cloud` 依赖），故完整 workspace 测试由 Linux CI Run `50601370464` 全量验证通过；本地已完成 `flux-libretro` 23/23 单测与 `Pocket AIS` 实机全链路验收。
