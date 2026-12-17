# M7 Spec: 游戏库增强（收藏 / 最近游玩 / 时长、快捷检索与多盘选盘、Web ROM & 封面上传）

- **Branch**: `feat/m7-library-history-upload`
- **Base**: `main @ 4d2e5dcc`（含 PR #1–#7）
- **Target Hardware**: AISLPC Pocket AIS（RK3562 / 1024×768 4:3 / Mali-G52 GLES2 KMSDRM / Ubuntu GLIBC 2.39 BaseOS）
- **Scope**: 对标本机与 linkSlot 差距清单第 **1–3 项**（游戏库与管理模块）。

---

## 1. 模块一：收藏夹 / 最近游玩 / 游玩时长统计

### 1.1 持久化数据结构（`crates/flux-mod/src/lib.rs` 或 `crates/flux-core/src/history.rs`）
- 新增独立持久化文件 `play_stats.toml`（位于 `$FLUXUI_INSTANCE_DIR/play_stats.toml`，未设置时回退 `/mnt/sdcard/Config/play_stats.toml`），与 `user.toml` 解耦避免高频游玩记录污染用户偏好配置：
  ```rust
  #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
  pub struct GamePlayMeta {
      pub platform_id: String,
      pub rom_path: String,          // 规范化绝对路径作为唯一键
      pub title: String,
      #[serde(default)]
      pub favorite: bool,
      #[serde(default)]
      pub play_count: u32,
      #[serde(default)]
      pub play_seconds: u64,
      #[serde(default)]
      pub last_played_unix: u64,
  }

  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  pub struct PlayStatsStore {
      #[serde(default)]
      pub entries: BTreeMap<String, GamePlayMeta>, // key = rom_path
  }
  ```
- 提供 `PlayStatsStore::load` / `save`（原子临时文件 + rename）、`toggle_favorite`、`record_session(platform_id, rom_path, title, duration_secs, now_unix)`、`recent_entries(limit)`（按 `last_played_unix` 降序）、`favorite_entries()`（按标题升序）。
- **游玩时长统计时机**（`crates/flux-app/src/ui/mod.rs`）：
  - **进程内直启 libretro**：从进入 `run_ingame_loop` 开始计时，在 `InGameExit::Suspended` 与 `InGameExit::Exited` 时累加本次活跃游玩秒数（挂起在主界面期间不计时，恢复继续重新计时），`>= 1s` 即落盘。
  - **外部模拟器（RetroArch / EmmcBridge / Direct）**：从启动前计时至进程退出后累加并落盘。

### 1.2 掌机 UI 交互与展示（`crates/flux-app/src/ui/state.rs`、`render.rs`、`mod.rs`）
- **顶部栏分类扩展**（`CategoryTab`）：
  - 保留原有 5 个硬件分类，并在最左侧/右侧增加 **「最近」** 与 **「收藏」** 两个虚拟视图入口（或整合进顶部 Tab：`全部 / 最近 / 收藏 / 掌机 / 卡带 / 光盘 / 街机`；需测量 1024px 宽度确保与右侧状态栏无重叠，必要时将「街机与移植」简写为「街机」以留足横向安全边距）。
  - 「最近」视图按 `last_played_unix` 降序展示所有跨平台最近玩过的游戏（自动过滤磁盘上已不存在的 ROM），每行带平台短标签如 `[GBA]`；
  - 「收藏」视图展示所有已标星游戏，同样支持跨平台直接启动。
- **一键收藏快捷键**：
  - 在主界面游戏列表按下 `SELECT`（`InputAction::ToggleFavorite`）切换当前选中游戏的收藏状态，播放 `SfxKind::Toggle` 并弹出 Toast（`已加入收藏` / `已取消收藏`）。
  - 列表行与右侧元数据标题旁对已收藏游戏显示金色星标徽记（如 `★`）。
- **游玩时长展示**：
  - 右侧元数据胶囊行增加游玩时长标签（例如 `已玩 12m` / `已玩 2.5h` / `未游玩`），未玩过时可省略或显示柔和提示。

---

## 2. 模块二：游戏检索 / 快捷跳转 / 多盘选盘

### 2.1 首字母 / 字符分组快捷跳转（掌机零输入负担）
- 在 `crates/flux-app/src/ui/state.rs` 与 `mod.rs` 中：
  - **按住或点按 `L2` / `R2`（或在主界面新增快捷跳转索引条）**：
    - `L2` / `R2` 在游戏列表中按 **首字符分组（`#` / `A`–`Z` / 汉字首字）快速跳到上一组 / 下一组**，并弹出短暂的大字首字母浮层 OSD（`1.0s`），解决几百款 ROM 时逐行翻页慢的问题；
    - 同时支持在 Web 管理页或掌机「搜索过滤」弹窗（例如系统菜单新增「搜索当前列表」或长按 `Y` 唤起轻量化筛选条：`全部 / 收藏 / A–Z / 关键词`）实时过滤列表。
- **保持原有按键零冲突**：
  - `L1 / R1` 仍为切换顶部分类；`L2 / R2` 专门用于当前列表的首字母/快速跳页；`Y` 仍为平台网格；`X` 仍为切主题；`START` 仍为系统菜单；`HOME` 仍为挂起/恢复。

### 2.2 多盘游戏选盘弹窗（`.m3u` / 多 CD）
- 当选中游戏的 `game.disc_paths.len() > 1` 且用户按 `A` 启动时：
  - 弹出简洁的 **「选择光盘启动」** 模态框，列出：
    1. `默认启动 (.m3u 自动多盘)`（若主入口为 `.m3u`）
    2. `Disc 1 — <文件名>`
    3. `Disc 2 — <文件名>` ...
  - 上下选择后按 `A` 使用所选盘片路径构建 `LaunchPlan`（或传给直启核心），按 `B` 取消返回列表。
  - 若当前已有该游戏的 `SuspendedSession`，直接 0ms 恢复而不重复弹窗。

---

## 3. 模块三：Web 端 ROM 与封面拖拽上传 / 管理（`crates/flux-web`）

### 3.1 新增 REST API 契约
| 方法与路径 | 说明 |
|---|---|
| `GET /api/library` | 返回当前已扫描游戏库（按平台分组，含 `platform_id`, `platform_name`, `rom_dir`, `extensions`, `games: [{ title, rom_path, filename, has_cover, favorite, play_seconds, last_played_unix, disc_count }]`），支持 `?platform=<id>&q=<keyword>` 过滤 |
| `POST /api/library/favorite` | JSON `{ "rom_path": "...", "platform_id": "...", "title": "..." }` 切换收藏状态并递增 `reload_seq` |
| `POST /api/roms/upload` | 上传 ROM 至目标平台目录（Header `X-Platform-Id` + `X-Filename`，采用**流式写入磁盘**而非一次性读入内存，支持大体积光盘镜像如最高 2GB，防止 Pocket AIS 内存 OOM！校验平台合法、文件名无路径穿越且后缀匹配该平台 `extensions`）；上传完成后递增 `reload_seq` 触发掌机热刷新游戏库 |
| `DELETE /api/roms` | JSON `{ "platform_id": "...", "filename": "..." }` 安全删除指定平台目录下的单个 ROM（严格路径净化 + 校验位于对应平台 ROM 目录内）并递增 `reload_seq` |
| `POST /api/covers/upload` | 为指定游戏上传或替换封面图片（Header `X-Platform-Id` + `X-Rom-Stem` + `X-Filename`，≤15MB，PNG/JPG，保存至该平台 `Imgs/<rom_stem>.<ext>` 供扫描器直接识别；若上传的是 JPG 需确认 `flux-core` 封面扫描与 `state.rs::get_cover` 使用 `load_image` 兼容 JPG 封面！），递增 `reload_seq` 并清封面缓存 |
| `GET /api/covers/file?platform=<id>&stem=<stem>` | 返回游戏当前封面原图供 Web 端游戏列表预览（路径穿越防护） |

### 3.2 关键细节修复（确保封面闭环）
- 检查 `crates/flux-core/src/scanner.rs` 与 `crates/flux-app/src/ui/state.rs::get_cover`：
  - 确保封面扫描同时识别 `.png` / `.jpg` / `.jpeg`；
  - `state.rs::get_cover` 改用 `crate::canvas::load_image`（而非仅 `load_png`），并在 `apply_hot_reload` 时 `self.cover_cache.clear()`，保证网页端替换封面后掌机端 ≤300ms 立即生效。

### 3.3 Web 前端新增「游戏库」页签（`crates/flux-web/src/assets/index.html`）
- 新增第 5 个页签 **「游戏库与上传」**：
  - 顶部平台下拉筛选 + 关键词实时搜索框 + 拖拽上传 ROM 区域（带实时上传进度条 `XMLHttpRequest.upload.onprogress`）；
  - 游戏卡片/列表显示封面缩略图、标题、收藏星标开关、累计游玩时长、以及「更换封面」按钮（点击选 PNG/JPG 立即上传并刷新缩略图）。

---

## 4. 硬件红线与验收清单

### 硬件红线
- **绝不写入 eMMC `/dev/mmcblk0`**；`play_stats.toml`、上传的 ROM 和封面全部落在 TF 卡（`/mnt/sdcard/...` 或 `$FLUXUI_INSTANCE_DIR`）。
- **大 ROM 上传严禁整包加载进 RAM**：`POST /api/roms/upload` 必须分块流式 `std::io::copy` 写入临时文件后再原子 `rename`，确保 Pocket AIS 内存安全。
- 保留 KMSDRM 16.6ms 节拍器与 64 位 `evdev ioctl` 不变量。

### 自动化测试（必须全绿且 0 警告）
1. `cargo test --workspace`：
   - `PlayStatsStore` 持久化往返、收藏切换、游玩时长累加与最近游玩排序单测；
   - 首字符分组跳转（`L2`/`R2` 索引计算）与多盘选盘逻辑单测；
   - Web API 集成单测：`GET /api/library` 过滤、`POST /api/roms/upload` 流式上传 + 后缀校验 + 路径穿越拦截、`POST /api/covers/upload` 封面替换（PNG/JPG）与 `reload_seq` 递增。
2. `cargo check --workspace --target aarch64-unknown-linux-gnu`：零警告。

### Pocket AIS 真机闭环验收
1. 主界面按 `SELECT` 收藏一款游戏，切到「收藏」Tab 可见且带星标；进入游戏玩数秒后退出，切到「最近」Tab 排在首位并显示游玩时长；
2. 在游戏列表按 `L2`/`R2` 验证首字母快速跳转 OSD；
3. 通过局域网 Web 页「游戏库与上传」拖拽上传一个测试 ROM 并为其上传一张 JPG/PNG 封面，掌机端免重启 ≤300ms 自动出现新游戏与封面；验收后通过 Web 或命令行清理测试 ROM、测试封面与测试游玩记录。
