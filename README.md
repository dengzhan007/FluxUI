# FluxUI

为 **Pocket AIS（RK3562 / Mali-G52 / 1024×768 4:3）** 与 [FluxOS](https://github.com/dengzhan007/FluxOS) 打造的原生 Rust 游戏前端、内置 Libretro 运行器与 `:8080` Web 管理台。

> **生态三仓联动**
> - **系统底座**：[`dengzhan007/FluxOS`](https://github.com/dengzhan007/FluxOS)
> - **掌机前端与 Web 管理台（本仓）**：[`dengzhan007/FluxUI`](https://github.com/dengzhan007/FluxUI)
> - **按需核心与扩展商店**：[`dengzhan007/FluxOS-Extensions`](https://github.com/dengzhan007/FluxOS-Extensions)

---

## 核心特性

### 1. 原生 60 FPS 掌机前端（KMSDRM + GLES2）
- **极速渲染与动态视觉**：无桌面环境开销，直驱 KMSDRM/GLES2 稳定 60 FPS；默认搭载 `Silk Waves` 动态着色器壁纸，支持静态/动态主题、全要素图标/音效/字体替换与多核并行字形预热。
- **内置 `flux-libretro` 直启运行器**：无需依赖外部 RetroArch 即可原生加载 64 位 Libretro 核心，支持 `SmartInteger` / `LcdGrid` / `Scanline` / 四通道滤镜、双套遮罩自动匹配（`Bezels/integer/` + `Bezels/fit/`）与动态反射边框。
- **多元游戏生态**：除传统主机/街机/掌机外，原生整合 **Ruffle Flash（`.swf`）**、**PortMaster** 与独立模拟器（如 PPSSPP），并支持 `.m3u` + `.chd` 多盘热换碟与 `.zip` 自动解压。
- **贴手掌机体验**：
  - **Fast-Resume 与 `R2` 游戏快切器**：关机自动存盘、开机秒续，游戏间快速切换。
  - **即时存档与防误覆写**：双次快存保留 `.undo` 回退副本，支持时光回溯（Rewind）、快进、金手指、游戏攻略阅读器与内置局域网联机（LAN Netplay）。
  - **精细硬件控制**：霍尔线性扳机与摇杆死区校准、6 分类掌机设置菜单、3 档性能策略（最高「满频」`2.016 GHz`）、PWM 风扇模式、屏幕色彩校正/护眼模式、摇杆 RGB 呼吸灯效与 `HOME + 音量键` 全局调亮度。
  - **Lua 5.4 脚本扩展**：内置安全沙箱支持社区 Lua Mod 扩展界面与交互。

### 2. 全功能 `:8080` Web 管理台
连接 Wi-Fi 后，在电脑或手机浏览器访问 `http://<掌机IP>:8080` 即可免拔卡完成全生命周期管理：

- **整合包与游戏导入**：统一支持多平台 `.zip` 整合包直传、TF 卡目录整合包扫描（兼容天马 G / ES-DE 媒体与中文元数据）及多平台批量勾选导入。
- **可视化热键工作室（Hotkey Studio）**：交互式 Pocket AIS 双视图按键地图，支持实机 `evdev` 实时按键录入、长按/双击阈值滑块、冲突一键互换与游戏内免重启热重载。
- **扩展中心与核心/BIOS 管理**：对接 [`FluxOS-Extensions`](https://github.com/dengzhan007/FluxOS-Extensions) 一键/批量安装 `.fxp` 核心与存档同步扩展（SaveDeck / GBAStation），支持 URL 直装与 GitHub 镜像前缀；内置 BIOS 缺失扫描与自动归位上传。
- **云存档与整机备份**：内置 WebDAV / LinkSave 多云配置与冲突处理，支持一键导出/恢复 `Config/` 与 `Saves/` `.zip` 备份包。
- **系统服务与固件升级**：一键开关 SMB / FTP / SSH、切换 USB-C 模式（ADB / UMS）、配置风扇曲线/显示校色/遮罩/金手指/字体/壁纸，以及浏览器直接上传 `.aisupd` 完成 A/B OTA 升级。

---

## Workspace 架构

```text
FluxUI/
├── crates/
│   ├── flux-app/       # 主二进制入口、KMSDRM/GLES2 渲染管线、UI 状态机与游戏启动调度
│   ├── flux-libretro/  # 原生 Libretro 运行器（视频/音频/输入/即时存档/倒带/滤镜/遮罩）
│   ├── flux-web/       # :8080 HTTP/JSON Web 管理台、整合包导入与热键录入服务
│   ├── flux-core/      # 平台目录、ROM 扫描、配置模型、存档与云同步抽象
│   └── ...             # 其余辅助模块（主题、Lua 沙箱、硬件控制等）
├── config/             # platforms.toml 平台与核心默认映射表
└── tools/              # librkcrypto stub、bezel/drm hook 与内置资源拉取脚本
```

---

## 本地构建与测试

### 运行主机单元测试
```bash
cargo test --workspace
```

### 交叉编译 Pocket AIS (`aarch64`) 产物
```bash
# 需安装 gcc-aarch64-linux-gnu 与 libc6-dev-arm64-cross
rustup target add aarch64-unknown-linux-gnu
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app
```

> 正式发布包由 [`FluxOS`](https://github.com/dengzhan007/FluxOS) 的 `Build Pocket AIS (RK3562)` 工作流自动拉取本仓 `main` 并打包进 `/opt/fluxui`。

---

## 待办与协作

- **唯一待办清单（SSOT）**：所有 `FluxOS` 与 `FluxUI` 的任务、排期与实机验收状态均统一维护于 [`dengzhan007/FluxOS/docs/TODO.md`](https://github.com/dengzhan007/FluxOS/blob/main/docs/TODO.md)。
