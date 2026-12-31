# FluxUI

[**FluxOS**](https://github.com/dengzhan007/FluxOS)（首发适配 **AISLPC Pocket AIS / RK3562 / 1024×768**）的内置 Rust 掌机前端，支持全平台游戏调度、KMSDRM/GLES2 渲染、主题换肤与局域网 Web 管理。

## 核心特性

- **全平台声明式调度（`flux-core`）**：通过 `config/platforms.toml` 统一接管 libretro 核心、独立模拟器（PPSSPP / DraStic / Flycast / DuckStation）与 PortMaster（经由 `baseos-emmc-bridge` 或原生二进制），自动隐藏空平台、自动折叠多盘 `.m3u`/`.cue` 并兼容 `gamelist.xml` 封面与中文名。
- **极速 1024×768 视觉与硬件联动（`flux-app` + `flux-led`）**：面向 4:3 高分屏优化的双栏大图封面界面、4×3 平台图标网格浮层、3 套参数化轻动效（卡带 / 光盘 / 投币），并原生对接 `/run/baseos-led.sock` 实现摇杆灯主题色与音乐律动。
- **主题、遮罩与 Lua Mod 扩展（`flux-mod`）**：`scheme.toml` 换肤 + 自定义无图封面剪影/色板 + 自定义核心/独立模拟器扩展，详见 [`docs/THEME_AND_MOD_GUIDE.md`](docs/THEME_AND_MOD_GUIDE.md)；全平台遮罩制作与自动镂空对齐规范见 [`docs/BEZEL_GUIDE.md`](docs/BEZEL_GUIDE.md)。
- **Web 管理端与全平台云存档（`flux-web`）**：局域网 ROM/封面/Mod/启动动画管理，并在外部启动器生命周期（启动前拉取 / 退出后回传）挂接 `LinkSave` / WebDAV 云存档。

## 工作区结构

```text
FluxUI/
├─ Cargo.toml                  Rust Workspace 定义
├─ config/
│  └─ platforms.toml           全平台声明清单（分组 / 介质类型 / 主题色 / 启动器）
├─ crates/
│  ├─ flux-core/               平台清单、ROM 扫描与多盘折叠、gamelist.xml、外部启动器
│  ├─ flux-led/                FluxOS /run/baseos-led.sock 非阻塞摇杆灯客户端
│  ├─ flux-mod/                scheme.toml 主题配置与 Mod 清单加载
│  ├─ flux-web/                Web 管理服务与 LinkSave 云存档接口
│  └─ flux-app/                主入口（KMSDRM/GLES2 渲染循环、内置 libretro 与诊断 CLI）
├─ docs/
│  ├─ ARCHITECTURE.md          三层解耦架构与 FluxOS / Pocket AIS 适配规范
│  ├─ BACKLOG.md               待办已统一迁至 FluxOS/docs/TODO.md（重定向占位）
│  ├─ BEZEL_GUIDE.md           遮罩（Bezel）PNG 制作与自动镂空对齐规范
│  └─ THEME_AND_MOD_GUIDE.md   面向社区的 scheme.toml / mod.toml 字段速查与示例
├─ packaging/baseos/           [已退役占位] 旧多前端兼容层（Pocket AIS 统一由 FluxOS 原生拉起）
└─ .github/workflows/ci.yml    单元测试与 aarch64 交叉构建流水线
```

## 本地构建与测试

```sh
cargo test --workspace
cargo run -p flux-app -- --list-platforms --platforms config/platforms.toml
```

## 集成到 FluxOS 镜像

FluxUI 已作为默认前端直接集成在 [**FluxOS**](https://github.com/dengzhan007/FluxOS) 根文件系统中，随 `.img.zip` 整包镜像与 `.aisupd` A/B 升级包一并构建和发布；TF 卡 `BASEOS-AIS` 分区下的 `/mnt/sdcard/.fluxui/` 保留用于存放用户配置、主题、封面缓存与存档等运行时数据。
