# FluxUI Handoff — M16 实现与实机验收（Web 合集 ZIP + `.fxp` 扩展包 + Lua 5.4 脚本 Mod 沙箱）

- **Active Owner**: `Gemini-Web`
- **Branch**: `feat/m16-collection-fxp-lua` (based on `main` @ `223dcbdf0ead26c4e58f6911913b9ad25312cf1d`)
- **Spec / Backlog**: `docs/BACKLOG.md`（M16 章节）
- **Review / Merge Owner**: `Gemini-Web`（PR 仅在用户明确批准后合并）

## 硬性约束
- **禁止本地交叉编译 `aarch64`**：本地运行 `cargo test --workspace` 验证 Host 单测；`aarch64` 产物统一推送至 `feat/m16-collection-fxp-lua`，等待 GitHub Actions CI（`Host Check & Test` + `Build Pocket AIS (aarch64)`）全绿后，再用 `tools/adb-update.ps1 -RunId <run_id> -NoReboot` 部署实机验收。
  - **特别注意 `mlua` 交叉编译**：引入 `mlua`（`features = ["lua54", "vendored", "serialize"]`）后会在 `build.rs` 调用 C 编译器编译 Lua 5.4；请核查 `.github/workflows/ci.yml` 中 `Build Pocket AIS (aarch64)` 步骤是否已设置 `CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc`（必要时补充，确保 `aarch64` 编译一次通过）。
- **严禁写入内部 eMMC `/dev/mmcblk0`**：所有合集暂存、分片上传目录、`.fxp` 安装记录 `installed.json`、Lua Mod 权限表 `mod_permissions.toml` 均落在 TF 卡配置目录或 `/tmp`（分片临时目录优先放 TF 卡或按空间安全落盘并及时清理，注意 `/run` 仅 32 MB `tmpfs`）。
- **保持掌机界面简洁**：M16 所有导入/导出、`.fxp` 扩展包管理、Lua 权限开关与手动动作卡片均放在 **Web 管理端**（`:8080`）；掌机端不新增 START 菜单项。
- **不得直接 push `main` 或自行合并 PR**；无需 `--dump-frame` 或截屏检查。

---

## 模块 A：Web 合集导入 / 导出（Collection ZIP）

建议新增模块：`crates/flux-web/src/collection.rs`

### A1. 导出格式（`fluxui-collection.json` + ZIP 容器）
- **路由**：`GET /api/collections/export?platform=<platform_id>[&include_saves=0]`
  - 默认 `include_saves=0`（**默认绝不包含存档**，防止跨机导入误覆盖用户存档）；仅显式传 `include_saves=1` 时才可选附带。
- **打包内容**（按单个平台流式写入临时 ZIP 后流式响应 `Content-Disposition: attachment; filename="fluxui-collection-<platform_id>.zip"`，响应完清理临时文件）：
  - 根目录 `fluxui-collection.json`：
    ```json
    {
      "schema_version": 1,
      "exported_at_unix": 1766200000,
      "platform_id": "gba",
      "platform_name": "Game Boy Advance",
      "rom_dir": "GBA",
      "include_saves": false,
      "items": [
        {
          "title": "Metroid Fusion",
          "rom_rel": "roms/Metroid Fusion.gba",
          "rom_sha256": "<64-hex>",
          "rom_size": 8388608,
          "cover_rel": "covers/Metroid Fusion.png",
          "info_txt_rel": "info/Metroid Fusion.txt",
          "video_rel": "videos/Metroid Fusion.mp4",
          "guide_rels": ["guides/Metroid Fusion.epub"],
          "cheat_rel": "cheats/Metroid Fusion.cht"
        }
      ]
    }
    ```
  - 对应文件目录：`roms/`、`covers/`、`info/`（TXT 简介）、`videos/`（MP4 预览）、`guides/`（TXT/EPUB 攻略）、`cheats/`（`.cht` 金手指）。
- **SHA-256 计算**：复用或新增纯 Rust 轻量 SHA-256 工具函数（不引入重型 OpenSSL 依赖，可复用 `flux-cloud` 已有 SHA-256 或引入 `sha2` crate）。

### A2. 8 MiB 分片上传导入与 SHA-256 自动去重
- **分片上传 API**（适配大合集 ZIP，支持断点/顺序分片，单片上限 `8 MiB`）：
  1. `POST /api/collections/import/init` → body `{"filename":"...","total_size":123456,"chunk_size":8388608}` → 返回 `{"upload_id":"...","chunk_size":8388608}`；
  2. `POST /api/collections/import/chunk?upload_id=<id>&index=<n>`（body 为原始二进制分片，单块校验 `<= 8 MiB`，落盘到 `<saves/config同级tmp>/fluxui_col_upload_<id>.part` 指定偏移或按序拼接）；
  3. `POST /api/collections/import/commit` → body `{"upload_id":"...","target_platform":"<可选覆盖>"}` → 校验 ZIP（Zip Slip / 符号链接 / 路径白名单拦截）、解析 `fluxui-collection.json`、执行按 ROM SHA-256 去重导入：
     - 扫描目标平台现有 ROM 计算 SHA-256（大文件流式分块哈希）；
     - 若待导入 ROM 的 `sha256` 已存在：**跳过 ROM 写入**（计数 `skipped_duplicates`），仅补齐缺失的封面 / 简介 / 视频 / 攻略 / 金手指（不覆盖已有文件）；
     - 若不存在：原子写入 ROM 与全部关联资源（重名但不同 SHA-256 时自动加短哈希后缀防覆盖）；
     - 导入完成后递增 `ctx.reload_seq`、清理临时分片文件，返回 JSON 摘要：`{"ok":true,"platform_id":"...","imported":N,"skipped_duplicates":M,"assets_added":K,"errors":[]}`。
  4. `DELETE /api/collections/import/<upload_id>`：取消并清理未完成分片。
- **Web 管理端**：在「游戏库 / ROM 管理」或独立卡片提供「导出当前平台合集 ZIP」按钮，以及支持进度条显示的 8 MiB 自动分片上传导入器。

---

## 模块 B：`.fxp` 扩展包（FluxUI Pack）

建议新增模块：`crates/flux-web/src/fxp.rs`

### B1. 包规范与安全校验
- **命名约定**：`fluxui-pack-<id>-v<version>.fxp`（ZIP 容器，根目录必须含 `pack.json`）。
- **`pack.json` Schema**：
  ```json
  {
    "schema_version": 1,
    "id": "psx-extras",
    "name": "PS1 扩展资源包",
    "version": "1.0.0",
    "kind": "platform",
    "description": "包含 PS1 平台覆盖与 DAT",
    "files": [
      {
        "src": "payload/platforms/psx.toml",
        "dest": "platforms.d/psx.toml",
        "size": 512,
        "sha256": "<64-hex>",
        "no_overwrite": false
      }
    ]
  }
  ```
- **`kind` 枚举**：`"core"` | `"platform"` | `"theme"`。
- **强制安全守卫**：
  1. 复用 `modzip` 的 Zip Slip / 符号链接 / Zip Bomb 校验；
  2. **逐文件 `size` 与 `sha256` 严格校验**：在 staging 目录解压时实时校验，任一文件不匹配则整包回滚（零残留）；
  3. **目标路径白名单**（`dest` 必须为相对路径且无 `..`）：
     - `kind = "core"`：仅允许写入 `Cores/`（`*_libretro.so` 或核心运行文件）与 `Mods/<id>/`；
     - `kind = "platform"`：仅允许写入 `platforms.d/`、`BIOS/`（**强制不覆盖用户已有 BIOS 文件**，无论 `no_overwrite` 字段如何）、`DAT/`、`Mods/<id>/`；
     - `kind = "theme"`：仅允许写入 `Mods/<id>/` 或 `Themes/<id>/`；
     - **严禁写入** `Games/`、`Saves/`、`user.toml`、`cloud_sync.toml`、`play_stats.toml`、`mod_permissions.toml` 或任何绝对路径。
- **安装记录 `installed.json`**（存放于配置目录 `<config_dir>/fxp/installed.json`）：
  - 记录每个已安装包的 `id`、`name`、`version`、`kind`、`installed_at_unix`、`files_installed`（实际新写入的文件相对路径列表，跳过未覆盖的 BIOS 不记入待删列表，保证卸载时绝不误删用户原有 BIOS）。
- **一键卸载安全边界**：
  - 仅删除 `installed.json` 中记录的该包实际安装文件，清理空目录，并从 `installed.json` 移除条目；**绝不触碰 ROM、存档、用户原有 BIOS 与 `user.toml`**。

### B2. Web API 与前端
- `GET /api/fxp/installed`：列出已安装 `.fxp` 扩展包（`id`, `name`, `version`, `kind`, `files_count`, `installed_at_unix`）。
- `POST /api/fxp/install`：支持上传单个 `.fxp` 文件（`X-Filename` 或 multipart，支持前端循环批量上传多个 `.fxp`）；校验安装完成后递增 `ctx.reload_seq`，返回安装结果（含跳过的已有 BIOS 列表）。
- `DELETE /api/fxp/<id>`：一键卸载指定扩展包并递增 `ctx.reload_seq`。
- **Web 管理端**：在 Mod/扩展管理标签页新增「`.fxp` 扩展包」区域，支持多选 `.fxp` 批量上传安装、查看已安装列表（带 `core` / `platform` / `theme` 徽章）与一键卸载。

---

## 模块 C：Lua 5.4 脚本 Mod 沙箱

建议新增模块：`crates/flux-mod/src/lua_sandbox.rs`（`flux-mod` 引入 `mlua = { version = "0.10", features = ["lua54", "vendored", "serialize"] }`）

### C1. Mod 目录结构（`action.json` + `main.lua`）
脚本 Mod 位于现有 Mod 搜索目录（如 `/mnt/sdcard/Mods/<mod_id>/`），包含：
- `action.json`：
  ```json
  {
    "id": "rom-cleaner",
    "name": "合集整理助手",
    "version": "1.0.0",
    "description": "整理重复封面与空目录",
    "entry": "main.lua",
    "hooks": ["after_boot", "after_upload", "manual"],
    "permissions": ["fs_read_roms", "log"],
    "manual_actions": [
      { "id": "scan_orphans", "label": "扫描孤立封面", "confirm": false }
    ]
  }
  ```
- **支持的生命周期钩子**：`after_boot`、`before_upload`、`after_upload`、`before_download`、`after_download`、`after_sync`、`manual`（由 Web 端手动动作卡片触发，传入 `action_id`）。

### C2. 权限表 `mod_permissions.toml` 与沙箱隔离
- 配置文件：`<config_dir>/mod_permissions.toml`，按 `mod_id` 持久化记录：
  - `enabled: bool`（**新发现的脚本 Mod 默认 `enabled = false`，且所有敏感权限默认拒绝**，需用户在 Web 端显式开启/授权）
  - `granted: Vec<String>`（细粒度权限集合：`log`、`notify`、`fs_read_roms`、`fs_write_roms`、`fs_read_config`、`read_status`）。
- **Lua 5.4 沙箱硬隔离**：
  - 使用 `Lua::new_with(StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8, LuaOptions::default())`（**彻底禁用 `io`、`os`、`package`、`debug`、`dofile`、`loadfile`**）；
  - 设置内存上限（如 `set_memory_limit(16 * 1024 * 1024)`，16 MiB）与指令数/超时钩子（如每 10,000 条指令检查执行耗时 `> 3s` 立即中止，防止死循环卡死主线程/Web 线程）；
  - 仅暴露受控的全局 `flux` 表：
    - `flux.log(msg)`（记录到受限缓冲，返回给 Web 调用结果）
    - `flux.list_dir(rel_path)` / `flux.read_text(rel_path)` / `flux.write_text(rel_path, content)`：仅在对应权限已授予时放行，且路径严格限制在授权根目录内（`canonicalize` + 防 `..` 与符号链接逃逸）；
    - `flux.status()`：返回只读平台数/版本等基本信息（需 `read_status` 权限）。
- **钩子接入点**：
  - 启动完成后异步/非阻塞触发 `after_boot`；
  - `flux-web` 在 ROM 上传前后触发 `before_upload` / `after_upload`，云同步后触发 `after_sync`（任一脚本异常只记录日志，**绝不阻塞或导致核心业务崩溃**）。

### C3. Web API 与前端权限/动作卡片
- `GET /api/mods/scripts`：发现并返回所有带 `action.json` 的 Lua 脚本 Mod（含元数据、声明的 `hooks`/`permissions`/`manual_actions`、当前 `enabled` 与已授权 `granted` 列表）。
- `POST /api/mods/scripts/permissions`：body `{"mod_id":"...","enabled":true,"granted":["log","fs_read_roms"]}`，持久化写入 `mod_permissions.toml`。
- `POST /api/mods/scripts/run`：body `{"mod_id":"...","action_id":"..."}`，在沙箱中执行 `manual` 动作，返回 `{"ok":true,"logs":[...],"result":...,"duration_ms":...}`（未启用或越权返回 `403`）。
- **Web 管理端**：新增「脚本 Mod 与权限」区块，展示每个脚本 Mod 的启用开关、权限勾选框，以及已启用 Mod 的手动动作触发按钮与执行日志输出。

---

## 测试与验收要求

1. **Host 单元测试（`cargo test --workspace` 全绿）**：
   - `collection`：单平台导出（验证默认不含存档）、8 MiB 分片上传拼接、SHA-256 重复 ROM 跳过且补齐缺失资源、Zip Slip 拦截；
   - `fxp`：合法 `core`/`platform`/`theme` 包安装与 `installed.json` 记录、篡改单字节触发 SHA-256 校验失败并整包回滚、路径白名单拒绝写入 `Games/`/`Saves/`/`user.toml`、已有 BIOS 绝不被覆盖、一键卸载不删用户原有 BIOS 与存档；
   - `lua_sandbox`：`os.execute` / `io.open` / `require` 沙箱拦截、死循环超时熔断、未授权权限拒绝、授权后受限目录读写与 `manual` 动作返回值、`mod_permissions.toml` 持久化。
2. **GitHub Actions CI 全绿**：推送至 `feat/m16-collection-fxp-lua` 后确认 `Host Check & Test` 与 `Build Pocket AIS (aarch64)`（含 vendored Lua 5.4 交叉编译）双绿。
3. **Pocket AIS 实机验收**（部署 CI Run 产物后通过 `adb` + HTTP API 验证，测完还原现场）：
   - **M16-1**：导出一个有 ROM 的平台合集 ZIP，核对 `fluxui-collection.json` 且无存档；将该 ZIP 分片上传导入同一平台，验证 `skipped_duplicates` 正确去重不重复写 ROM；
   - **M16-2**：构造临时 `.fxp` 测试包（含 `pack.json` + 校验和），验证上传安装、篡改校验和拒绝、BIOS 不覆盖与一键卸载清理；
   - **M16-3**：在 `/mnt/sdcard/Mods/test_lua_mod/` 放置测试 `action.json` + `main.lua`，验证默认未启用拒绝运行、Web API 授权开启后 `POST /api/mods/scripts/run` 正常返回日志与结果、越权/沙箱危险调用被拦截，测完清理临时 Mod 与配置。
4. 完成后在下方回填验收报告，将顶部 `Active Owner` 改回 `Gemini-Web` 并推送至 `feat/m16-collection-fxp-lua`。

---

## Implementation & Verification Report (Antigravity)

- **CI Run / Commit**: Run `50599026453` / `7a18db9dec9b81bd853831c54cd469da0f7da863`（PR #52，`fluxui` SHA256: `38478db74251fb34f5eb5af10e61b59083b3f445734784bebc14001ab7ba8229`）
- **测试设备**: `pocket-ais-baseos`
- **验收汇总表**:

| 编号 | 验收项 | 结果 (`PASS`/`FAIL`) | 关键输出 / 备注 |
| --- | --- | --- | --- |
| M16-1 | Web 合集 ZIP 导出 + 8 MiB 分片导入 + SHA-256 去重 | `PASS` | `GET /api/collections/export?platform=fc` 导出 `32800` B，`fluxui-collection.json` 校验 `schema_version=1`、`include_saves=false`、`saves/*` 条目数为 `0`；8 MiB 分片上传 `init→chunk→commit` 返回 `{"imported":0,"skipped_duplicates":1,"assets_added":0,"errors":[],"ok":true}`。 |
| M16-2 | `.fxp` 扩展包 SHA-256 校验、白名单、BIOS 保护与一键卸载 | `PASS` | 篡改包返回 HTTP `400` 拒绝；合法 `m16-test-pack` 安装 `1` 文件并跳过已有 BIOS（`skipped_bios: ["BIOS/m16_dummy_bios.bin"]`，内容保持 `USER_ORIG_BIOS`）；`GET /api/fxp/installed` 正常列出；`DELETE /api/fxp/m16-test-pack` 返回 `removed_files: 1`，原有 BIOS 完好保留。 |
| M16-3 | Lua 5.4 沙箱隔离、权限管理与 `manual` 动作实测 | `PASS` | 发现 `test_lua_mod` 默认 `enabled:false, granted:[]`，未启用调用返回 HTTP `403`；授权 `["log","read_status"]` 后执行 `probe` 耗时 `1ms`，返回 `has_os=false, has_io=false, has_require=false, platform_count=46, logs=["hello from lua 5.4: manual:probe"]`；未授权调用 `flux.read_text` 返回 HTTP `403`。 |
| CI | `Host Check & Test` + `Build Pocket AIS (aarch64)`（含 `mlua`） | `PASS` | `.github/workflows/ci.yml` 已补充 `CC_aarch64_unknown_linux_gnu` / `AR_aarch64_unknown_linux_gnu`；`Host Check & Test`（1m0s）与 `Build Pocket AIS (aarch64)`（2m3s，含 `mlua` vendored Lua 5.4 交叉编译）双绿通过。 |
| Cleanup | 临时测试数据与现场完整还原 | `PASS` | 已清理 `/mnt/sdcard/Mods/test_lua_mod`、`/mnt/sdcard/BIOS/m16_dummy_bios.bin`、`mod_permissions.toml`、`tmp_collections`、`m16_test.toml`，`fxp/installed.json` 为 `{"packages":[]}`，并移除 `adb forward tcp:18080`。 |

- **异常 / 备注**: 本地 Windows 环境未安装 `gcc.exe`（`ring` 与 `lua-src` 均需要 C 编译器），故 Host 单测与 `aarch64` 交叉编译均通过 GitHub Actions CI Run `50599026453` 验证全绿。未修改任何 `main` 分支内容，未自行合并 PR #52。
