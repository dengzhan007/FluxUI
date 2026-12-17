# FluxUI 架构设计

## 1. 设计目标

FluxUI 脱离传统单机种 Slot 前端限制，围绕 **极速冷启、全平台覆盖、高颜值与强扩展性** 做三层解耦：

1. **全平台调度层（`flux-core`）**：与 UI 渲染完全分离，用 `config/platforms.toml` 声明平台分组、介质类型（`cart` / `disc` / `arcade`）、主题色与运行方式（`retroarch` / `emmc_bridge` / `direct`）。
2. **硬件与服务层（`flux-led` / `flux-mod` / `flux-web`）**：
   - `flux-led` 通过 `/run/baseos-led.sock` 非阻塞 `SOCK_DGRAM` 控制摇杆灯，桌面开发时无 socket 自动静默降级。
   - `flux-mod` 管理 `scheme.toml` 主题换肤与 Mod 清单（后续接入 `mlua` 沙盒）。
   - `flux-web` 承接局域网 Web 管理与全平台云存档同步（基于外部启动器 pre-launch / post-exit 钩子，天然覆盖独立模拟器与 PortMaster）。
3. **极速渲染与交互层（`flux-app`）**：
   - 首发适配 **Pocket AIS（RK3562 / 1024×768 / libmali-bifrost-g52 / ALSA card0 / play_joystick 含霍尔扳机）**。
   - 主视图采用左列表 + 右大图封面 + 平台主题色 + 虚化背景，按 `Y/Select` 呼出 4×3 平台网格浮层。
   - 启动动效由 `media_type` 参数化驱动（`cart` 插入 / `disc` 吸入 / `arcade` 投币），支持 `full / fast / off`。

## 2. BaseOS 多前端契约

FluxUI 严格遵循 `BaseOS-MultiFrontend` 标准包规范（`Frontends/fluxui/`）：

- `baseos-frontend.conf`：`package_api=1`、`volume_owner=system`、`power_owner=system`
- `profiles/pocket-ais.conf`：`profile_api=1`、Pocket AIS 1024×768 默认参数
- `launch.sh`：消费 `frontend-session` 导出的环境变量：
  - 共享游戏资产：`BASEOS_GAMES_DIR`、`BASEOS_SAVES_DIR`、`BASEOS_BIOS_DIR`、`BASEOS_CHEATS_DIR`、`BASEOS_OVERLAYS_DIR`、`BASEOS_SHADERS_DIR`
  - 私有隔离数据：`BASEOS_INSTANCE_DIR`、`BASEOS_CONFIG_DIR`、`BASEOS_DATA_DIR`、`BASEOS_USERDATA_DIR`

## 3. 演进里程碑

- **M1（当前骨架）**：Workspace、`platforms.toml`、多盘扫描与 `gamelist.xml` 解析、`/run/baseos-led.sock` 客户端、主题/Mod 清单模型、BaseOS 打包模板与 CI。
- **M2（首帧点亮）**：DRM/GBM + GLES + `fontdue` + `resvg` 1024×768 UI 与 Pocket AIS 输入/霍尔扳机适配，打通 `retroarch` 与 `baseos-emmc-bridge` 实机启动游戏。
- **M3（动效与声光）**：3 套参数化启动动效、`cpal` BGM 与 `/run/baseos-led.sock` 实时音乐律动。
- **M4（Web / 云存档 / Mod）**：迁入 `linkslot` / `LinkSave` Web 管理端、启动前后云存档同步与 `mlua` Mod 引擎。
