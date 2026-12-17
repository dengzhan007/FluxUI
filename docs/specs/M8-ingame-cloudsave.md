# M8 Spec：游戏内增强体验与全平台云存档同步（`M8-ingame-cloudsave`）

- **状态**: Spec 定稿，待 `Antigravity` 实施
- **分支**: `feat/m8-ingame-cloudsave`（基于 `main @ d1d19afc`）
- **前置里程碑**: M1–M7（PR #1–#8 已全部合入 `main`）

## 1. 背景与目标

对照 Pocket AIS 原生系统与 `linkSlot` 功能清单，M8 集中补齐 **4 项游戏内核心体验与跨设备同步能力**，同时发挥 FluxUI 覆盖全平台（含零重编扩展平台）的架构优势：

1. **即时存档截图缩略图预览**：直启 libretro 存盘同步截帧保存 PNG，暂停菜单切换槽位（0–9）实时预览缩略图与时间戳。
2. **全平台云存档同步（WebDAV / `LinkSave` 兼容）**：将云存档从部分平台扩展至 **FluxUI 全平台**（直启 libretro + RetroArch chroot + 独立模拟器 + `platforms.d/*.toml` 零重编平台），采用纯 Rust WebDAV 客户端，离线零阻塞、覆盖前自动备份。
3. **画面滤镜、自定义边框（Bezel）与金手指（Cheats）**：在直启渲染管线实现低开销像素滤镜与 Alpha PNG 边框叠加，接入标准 RetroArch `.cht` 金手指解析与游戏内即时开关。
4. **游戏内 FPS 浮层开关与实时回溯（Rewind）**：低侵入右上角 FPS 浮层 + 严格内存上限的环形缓冲实时倒带。

---

## 2. 模块一：即时存档截图缩略图预览

### 2.1 存储命名与兼容约定
- 存档目录沿用 `ingame::platform_save_dir(&saves_root, &platform.id)`（默认 `/mnt/sdcard/Saves/<platform>/`）。
- 槽位 `slot`（`0..=9`）存档文件为 `<rom_stem>.state<slot>`，配套缩略图路径为 `<rom_stem>.state<slot>.png`（兼容 RetroArch 命名）。
- **截帧与编码**：
  - 在 `save_state_file` 成功写入状态后，抓取当前核心最后一帧 `ARGB8888` 像素缓冲，按等比缩放至最大 `240×180`（近邻或盒式采样），通过工作区已有的 `png` crate 编码写入 `<rom_stem>.state<slot>.png`（先写 `.tmp` 再原子 `rename`）。
  - 截帧编码失败仅记录 stderr warning，绝不导致主存档保存失败。

### 2.2 暂停菜单缩略图预览 UI
- 暂停菜单新增或强化「即时存档 / 读取存档」交互：当光标停留在存档/读档行或切换槽位 `0–9` 时，在暂停面板右侧（或内嵌预览区）显示：
  - 该槽位的 `240×180` 缩略图（内存缓存，存盘覆盖后立即失效重载）；
  - 修改时间（本地 `YYYY-MM-DD HH:MM`）与文件大小（如 `412 KB`）；
  - 若槽位为空或缺少 `.png`，展示清晰的极简占位框（「空槽位」/「无预览图」）。

---

## 3. 模块二：全平台云存档同步（`crates/flux-cloud`）

### 3.1 新增轻量 Crate 与零 OpenSSL 依赖约束
- 新增工作区成员 `crates/flux-cloud`，保持 `flux-core` 零网络依赖。
- HTTP/WebDAV 客户端使用纯 Rust `ureq`（`default-features = false, features = ["tls", "gzip"]`，底层 `rustls` + `webpki-roots`），**严禁引入 `openssl-sys` 或依赖系统 `libssl-dev:arm64`**，确保 GitHub Actions `aarch64-unknown-linux-gnu` 零配置交叉编译通过。
- 支持标准 WebDAV 协议（坚果云 / Nextcloud / Alist / Synology / 自建 WebDAV）：`MKCOL`（递归建目录）、`PROPFIND`（`Depth: 1` 列目录解析 `href` / `getlastmodified` / `getcontentlength` / `getetag`，复用工作区已有的 `roxmltree`）、`GET`（流式下载至 `.tmp` 再 `rename`）、`PUT`（流式上传）。

### 3.2 独立配置与敏感信息保护
- 配置文件独立落盘 `$FLUXUI_INSTANCE_DIR/cloud_sync.toml`（回退 `/mnt/sdcard/Config/cloud_sync.toml`），绝不污染 `user.toml`：
  ```toml
  enabled = false
  provider = "webdav"
  endpoint = "https://dav.example.com/dav/"
  remote_root = "FluxUI/Saves"
  username = ""
  password = ""
  timeout_secs = 4
  sync_states = false          # 默认仅同步 SRAM/游戏内存档，可选开启同步即时存档（不含 .png 缩略图）
  auto_sync_on_launch = true
  auto_sync_on_exit = true
  ```
- **隐私与安全**：日志中禁止打印 `password` 或 `Authorization` 头；Web API 返回配置时仅返回 `has_password: bool`（留空提交表示保留原密码）。

### 3.3 全平台声明式存档规则（`PlatformSaveRule`）
- 在 `crates/flux-core/src/platform.rs` 的 `PlatformDef` 新增可选字段（向后兼容已有 `platforms.toml` 与 `platforms.d/*.toml` 零重编配置）：
  ```rust
  #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(default)]
  pub struct PlatformSaveRule {
      /// 相对 `/mnt/sdcard/Saves` 的子目录（默认 `<platform.id>`）
      pub save_subdir: Option<String>,
      /// 参与同步的后缀白名单（默认 srm/sav/mcr/mcd/eep/sra/fla/rtc/dsv/nv/hi）
      pub extensions: Vec<String>,
      /// 是否递归同步子目录（如 PPSSPP `PSP/SAVEDATA`、独立模拟器内存卡目录）
      pub recursive: bool,
      /// 远端命名空间（默认与 `platform.id` 一致，便于与 LinkSave 目录对齐）
      pub remote_namespace: Option<String>,
  }
  ```
- **RetroArch chroot 存档目录统一**：在 `crates/flux-core/src/launcher.rs` 生成 `/tmp/fluxui-ra.cfg` 时写入统一存档路径配置（指向 TF 卡 `/mnt/sdcard/Saves/<platform>` 对应的 chroot 绑定路径），使直启 libretro 与 RetroArch chroot 存档互通并统一纳入云同步。

### 3.4 冲突安全、备份与同步生命周期
- **本地清单**：在 `/mnt/sdcard/Saves/.flux_sync_manifest.json` 记录每个相对路径上次成功同步的 `(local_mtime, local_size, remote_etag, sha256)`，避免无变更文件重复上传。
- **单游戏快速同步（进入/退出游戏）**：
  - **启动前（`pre_launch`）**：同时接入直启 libretro 与外部 `LaunchHook`。仅针对当前平台/游戏相关存档发起检查，**硬超时 `timeout_secs`（默认 4s）**；无网/超时/认证失败时仅记录状态并弹轻量 Toast，**绝不阻塞进入游戏**。
  - **防丢档备份**：云端文件更新并即将覆盖本地文件前，强制先将本地旧文件复制到 `/mnt/sdcard/Saves/.cloud_backup/<platform>/<YYYYMMDD_HHMMSS>_<filename>`（单文件最多保留最近 5 份旧备份，超出自动清理）。
  - **退出后（`post_exit`）**：对比清单，仅上传发生变更的本地存档（绝不上传 `.state*.png` 缩略图或 `.tmp` 文件）。
- **Web 端联动**：
  - `GET /api/cloud/config`、`POST /api/cloud/config`、`POST /api/cloud/test`（验证连通性与目录权限）、`POST /api/cloud/sync`（手动触发同步并返回上传/下载/跳过计数与最近错误）。

---

## 4. 模块三：画面滤镜、自定义边框（Bezel）与金手指（Cheats）

### 4.1 轻量像素滤镜（`VideoFilter`）
- 在 `crates/flux-libretro/src/video.rs` 新增枚举：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum VideoFilter {
      #[default]
      None,           // 锐利近邻像素
      Scanline,       // CRT 水平扫描线（奇数目标行亮度 × 0.72，纯整数移位零浮点）
      LcdGrid,        // 掌机 LCD 点阵网格（边界像素微暗化，仅在放大倍数 >= 2x 时生效）
      SharpBilinear,  // 轻量双线性柔化（仅在缩放边界混合，兼顾像素锐度与抗锯齿）
  }
  ```
- **性能红线**：所有滤镜必须在 RK3562 单核上维持 **60 FPS（单帧缩放+滤镜 < 4ms）**，使用整数定点运算，禁止在热循环中堆分配。
- 支持在暂停菜单实时切换，并持久化到 `UserPrefs.video_filter`（支持全局默认 + 可选按平台覆盖 `platform_filters`）。

### 4.2 自定义边框（Bezel Overlay）
- 边框搜索优先级：
  1. `/mnt/sdcard/Bezels/<platform>/<rom_stem>.png`
  2. `/mnt/sdcard/Bezels/<platform>.png`
  3. 当前激活主题 `Mod` 目录下的 `bezels/<platform>.png`
  4. `/mnt/sdcard/Bezels/default.png`
- 加载时预缩放到 `1024×768` 并缓存为预乘/标准 `ARGB8888` 缓冲（仅加载一次）。
- 仅在 `AspectMode::AspectFit` 或 `AspectMode::Integer` 下，且 `UserPrefs.bezel_enabled` 为 `true` 时，在游戏画面绘制完成后按 Alpha 通道混合叠加边框（全透明区域 `alpha == 0` 快速跳过，不拖慢帧率）。
- 暂停菜单提供「边框覆盖：开 / 关」开关；Web 端提供 `POST /api/bezels/upload` 支持按平台上传 PNG 边框。

### 4.3 金手指（Cheats）
- **FFI 扩展（`crates/flux-libretro`）**：
  - 在 `ffi.rs` 与 `core.rs` 加载可选符号 `retro_cheat_reset` 与 `retro_cheat_set(index: u32, enabled: bool, code: *const c_char)`（若核心未导出则优雅降级为不支持，不影响核心加载）。
  - 提供安全封装 `LibretroCore::reset_cheats()` 与 `LibretroCore::apply_cheats(&[CheatEntry])`。
- **`.cht` 解析与回写**：
  - 新增 `crates/flux-libretro/src/cheats.rs` 解析标准 RetroArch `.cht` 文件：
    - 查找路径：`/mnt/sdcard/Cheats/<platform>/<rom_stem>.cht`（大小写不敏感 stem 匹配）。
    - 解析 `cheats = N`、`cheat{i}_desc`、`cheat{i}_code`、`cheat{i}_enable`（支持引号包裹值与注释行）。
    - 修改开关后原子写回 `.cht` 保留原条目，游戏启动时自动应用已启用的金手指。
- **暂停菜单与 Web 联动**：
  - 暂停菜单新增「金手指（N）」入口，进入二级列表可上下浏览并用 `A` 切换启用/禁用，退出子菜单即时调用 `reset_cheats` + `apply_cheats` 生效。
  - Web 端提供 `POST /api/cheats/upload` 上传 `.cht` 文件到指定平台目录。

---

## 5. 模块四：游戏内 FPS 浮层开关与实时回溯（Rewind）

### 5.1 FPS 浮层
- 在 `UserPrefs` 新增 `pub show_fps: bool`（默认 `false`），暂停菜单提供「FPS 显示：开 / 关」即时切换并落盘。
- 开启后在游戏画面右上角绘制半透明深色紧凑胶囊（如 `59.7 FPS`；快进时显示 `FF 119 FPS`；回溯时显示 `REWIND`），每 `250ms` 重算一次滚动帧率，避免逐帧文字栅格化开销。

### 5.2 环形缓冲实时回溯（`RewindBuffer`）
- 新增 `crates/flux-libretro/src/rewind.rs`：
  - 采用固定字节上限的环形队列 `VecDeque<Vec<u8>>`，默认预算 **`32 MiB`**（可在 `UserPrefs.rewind_buffer_mb` 配置，钳制在 `16..=64 MiB`）。
  - 采样间隔：默认每 **10 帧**（~166ms）捕获一次 `core.serialize()`，32 MiB 对 GBA（~150KB/帧）可稳定回溯 ~35 秒。
  - **OOM 保护红线**：单次 `serialize_size > 4 MiB` 的重型核心（如 PS1/N64/DC 等大状态核心）自动跳过回溯录制并在开启时弹出提示「当前核心存档过大，已自动禁用回溯」，严防 RK3562 内存抖动。
  - **默认关闭**：`UserPrefs.rewind_enabled` 默认为 `false`（省 CPU 与内存），可在暂停菜单一键开启。
- **热键集成**：
  - 在 `HotkeyConfig` / `HotkeyCommand` 中新增 `Rewind` 动作（默认映射 `HOME + L2` 或 `SELECT + L2` 长按触发，支持自定义且不与快进 `R2` 冲突）。
  - 触发回溯时每 ~100ms 弹出一条快照调用 `core.unserialize`，同步静音/降音避免杂音并在画面左上角显示 `« REWIND` 指示。

---

## 6. 持久化与兼容性清单

- `crates/flux-mod/src/lib.rs`（`UserPrefs`，所有新字段均带 `#[serde(default)]` 向后兼容旧 `user.toml`）：
  - `video_filter: VideoFilter`
  - `bezel_enabled: bool`（默认 `true`，无对应边框图时零开销跳过）
  - `show_fps: bool`（默认 `false`）
  - `rewind_enabled: bool`（默认 `false`）
  - `rewind_buffer_mb: u32`（默认 `32`）
- `crates/flux-core/src/platform.rs`：`PlatformDef.save_rule: Option<PlatformSaveRule>`（`#[serde(default)]`）。
- 独立云同步配置：`$FLUXUI_INSTANCE_DIR/cloud_sync.toml`（不写入 `user.toml`）。

---

## 7. 测试与验收标准

### 7.1 自动化测试（`cargo test --workspace` 零警告）
1. **存档缩略图**：模拟帧缓冲缩放至 `240×180` 并编码 PNG 落盘、空槽位/缺失 PNG 优雅回退单测。
2. **WebDAV 云同步（`flux-cloud`）**：使用 `tiny_http` 在本地起 Mock WebDAV 服务（模拟 `MKCOL`/`PROPFIND`/`GET`/`PUT`），覆盖：
   - 首次上传、远端较新拉取 + `.cloud_backup` 备份生成、本地较新推送、无变更清单跳过；
   - `.state*.png` 缩略图排除、跨平台 `PlatformSaveRule`（含 `recursive = true` 目录同步）；
   - 离线/超时快速失败不阻塞。
3. **滤镜 / 边框 / 金手指**：
   - `VideoFilter` 四档输出像素校验与边界尺寸安全；
   - `.cht` 解析、多条目启用/禁用、原子写回往返单测；
   - `RewindBuffer` 环形淘汰（严格遵守内存上限）、超大状态（>4 MiB）自动熔断单测。
4. **交叉编译**：`cargo check --workspace --target aarch64-unknown-linux-gnu` 零警告（验证无 OpenSSL C 依赖）。

### 7.2 Pocket AIS 真机闭环验收
1. 直启 GBA 游戏：
   - 存档后打开暂停菜单看到真实 `240×180` 缩略图与时间戳；
   - 依次切换 4 档滤镜、开启 FPS 浮层确认保持 ~59.7 FPS 无掉帧；
   - 开启回溯，游玩 10 秒后按住回溯热键顺利倒带且无爆音/卡顿；
   - 放入测试 `.cht` 文件在暂停菜单切换金手指并验证回写。
2. Web 端与云存档：
   - 在 Web 端配置测试 WebDAV（或局域网临时 WebDAV），点击「测试连接」与「立即同步」，验证存档上传/拉取及 `.cloud_backup` 备份逻辑；
   - 验收完成后清理测试 `.cht`、测试边框与临时同步配置。
