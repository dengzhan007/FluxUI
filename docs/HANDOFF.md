# Antigravity Handoff — PR #70 追加攻关：PCECD 直通段错误修复 + 全平台「能直通但未直通」大排查

> **PR**: `dengzhan007/FluxUI#70` (`feat/core-mods-ss-direct-and-ui-polish`)  
> **Active Owner**: `Antigravity`  
> **安全红线**: 严禁静默写入内部 eMMC `/dev/mmcblk0`；只允许部署到 `/mnt/sdcard/Frontends/fluxui`；**不要自行合并 PR #70**。

---

## 1. 上游已完成改动（`Gemini-Web`）

- **`crates/flux-libretro/src/ffi.rs`**：已补齐 `libretro.h` 原生 C ABI 常量与结构体定义（稳定版 Rust 零依赖）：
  - `RETRO_ENVIRONMENT_SET_AUDIO_BUFFER_STATUS_CALLBACK` (`62`)
  - `RETRO_ENVIRONMENT_SET_MINIMUM_AUDIO_LATENCY` (`63`)
  - `RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE` (`65`) + `RetroSystemContentInfoOverride`
  - `RETRO_ENVIRONMENT_GET_GAME_INFO_EXT` (`66`) + `RetroGameInfoExt`

---

## 2. 本轮两大任务（按顺序执行）

### 任务 A：攻克 PCECD（`beetle_pce_fast` / `beetle_pce`）直通 `.cue` 段错误
**上游定位根因**：
- 前序实测 `beetle_pce_libretro.so` 与 `beetle_pce_fast_libretro.so` 在加载 `PCECD/*.cue` 时均在未处理的 `env cmd=66 (0x42)`（`RETRO_ENVIRONMENT_GET_GAME_INFO_EXT`）后立即 `SIGSEGV (RC=139)`。
- 根因：`beetle-pce` / `beetle-pce-fast` 通过 **`RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE` (65)** 声明各扩展名的 `need_fullpath` / `persistent_data` 覆写规则（例如 `pce|sgx` → `need_fullpath = false`，而 `.cue`/`.ccd`/`.chd`/`.toc`/`.m3u` 光盘镜像 → `need_fullpath = true`），并在 `retro_load_game()` 中查询 **`RETRO_ENVIRONMENT_GET_GAME_INFO_EXT` (66)**。此前 `flux-libretro` 未实现 `65` 与 `66`，导致把 `.cue` 文本按内存 ROM 读入或未能提供 `RetroGameInfoExt`，引发核心 CD 加载路径崩溃。

**请按以下步骤在 `crates/flux-libretro/src/core.rs` 实现并实机验证**：
1. 在 `CallbackContext` 中新增：
   - `content_overrides: Vec<(Vec<String>, bool, bool)>`（保存核心在 `fn_set_env` / `fn_init` 阶段通过 `RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE` (65) 注册的 `(extensions, need_fullpath, persistent_data)` 列表，遇 `extensions.is_null()` 终止遍历）。
   - `game_info_ext: Option<Box<RetroGameInfoExt>>` 及其背后持有的 `CString`（`full_path` / `dir` / `name` / `ext`）与持久化 `rom_buf: Option<Vec<u8>>`（若 `persistent_data == true`，则保留到 `Drop`）。
2. 在 `load_inner()` 中：
   - 根据当前 ROM 扩展名查询 `ctx.content_overrides` 计算最终 `effective_need_fullpath` 与 `effective_persistent_data`（未命中 override 时回退到 `sys_info.need_fullpath`）。
   - 构造并填充 `ctx.game_info_ext`（`full_path`、`dir`、`name`、`ext`、`data`、`size`、`file_in_archive`、`persistent_data`），在 `environment_cb` 中响应 `RETRO_ENVIRONMENT_GET_GAME_INFO_EXT` (`66`)：将 `*(data as *mut *const RetroGameInfoExt) = ext_ptr; true`。
   - 补充单元测试覆盖 `SET_CONTENT_INFO_OVERRIDE` (`65`) 解析与 `GET_GAME_INFO_EXT` (`66`) 返回指针字段完整性。
3. **Pocket AIS 实机 `--smoke-core` 复测**：
   ```sh
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core beetle_pce_fast_libretro.so "/mnt/sdcard/Games/PCECD/Akumajou Dracula X Chi no Rondo CN.cue"
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core beetle_pce_libretro.so "/mnt/sdcard/Games/PCECD/Akumajou Dracula X Chi no Rondo CN.cue"
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core beetle_pce_fast_libretro.so "/mnt/sdcard/Games/PCE/Soldier Blade (USA).pce"
   FLUXUI_LIBRETRO_LOG=1 /mnt/sdcard/Frontends/fluxui/bin/fluxui --smoke-core beetle_pce_libretro.so "/mnt/sdcard/Games/PCE/Soldier Blade (USA).pce"
   ```
   - 如果 `PCECD` 在补齐 `65/66` 后仍有其他报错/崩溃，请结合 stderr / `gdb`（或 `addr2line` / `strace`）定位第二层根因（如 `syscard3.pce` BIOS 路径、CUE 内相对路径、或 VFS/Audio 回调）一并修通。
   - 实机验证 **`pce` 与 `pcecd` 均输出 `REAL_OUTPUT` 且无熔断/无闪退** 后：
     - 将验证通过的核心从 `DIRECT_LIBRETRO_DENYLIST` 移出（若 `beetle_pce_fast` 直通在 `pce`+`pcecd` 都 100% 稳定，直接保留它做默认直通；若仅 `beetle_pce_libretro.so` 100% 稳定，则可把 `pce`/`pcecd` 切至 `beetle_pce_libretro.so` 直通），并在实机上实际进游戏 + 暂停菜单 + 退出复测。

---

### 任务 B：全平台「能直通但未直通」大排查
完成任务 A 后，对照 `config/platforms.toml` 和 eMMC `/run/emmc-sys/usr/lib/libretro/*.so` 做一次系统性盘点，找出**所有原本能走 `flux-libretro` 直通、但目前没走直通（或隐性失败回落 RetroArch）的平台**：

1. **检查黑名单与街机平台（`fbneo` / `cps1`–`cps3` / `neogeo` / `mame`）**：
   - 检查 eMMC 是否预装了**不依赖 `GLIBC_2.40`** 的街机核心（例如 `fbalpha2012_libretro.so`、`fbalpha2012_cps1_libretro.so`、`fbalpha2012_cps2_libretro.so`、`fbalpha2012_cps3_libretro.so`、`fbalpha2012_neogeo_libretro.so`、`mame2003_libretro.so`、`mame2000_libretro.so`）。
   - 对 `mame2003_plus_libretro.so` 顺手复测一次（补齐 `65/66` 后是否仍段错误？如仍崩，记录原因即可，不强求）。
2. **抽查所有未在黑名单但尚未实机 `--smoke-core` 验证过的 2D/扩展平台**：
   - 重点检查 TF 卡 `/mnt/sdcard/Games` 下实际有 ROM 的平台，尤其是光盘/扩展平台：`segacd`、`3do`（`opera`）、`neogeocd`（`neocd`）、`pcfx`（`beetle_pcfx`）、`ws`/`wsc`（`beetle_wswan`）、`ngp`（`beetle_ngp`）、`lynx`（`handy`，同样使用 `65/66`！）、`vb`（`beetle_vb`）、`pokemini`、`pico8`（`fake08`）、`atari2600/5200/7800`、`msx`（`bluemsx`）、`dos`（`dosbox_pure`）、`scummvm`、`supergrafx`。
   - 对实测 `REAL_OUTPUT` 的平台标绿确认；若发现某个不在黑名单的核心实机直通会段错误或黑屏（且短期无简单修复），如实记录并在确认后加入 `DIRECT_LIBRETRO_DENYLIST` 避免踩坑。
3. **产出一张完整的「全平台直通现状表」**写回本文件末尾，明确标注：
   - 已实机直通 PASS 的平台
   - 本轮新打通直通的平台（如 `pce` / `pcecd` / 其他）
   - 经实证无法宿主机直通（缺 `GLIBC_2.40` / 3D `HW_RENDER` / 独立模拟器）需保持外置的平台

---

## 3. 验收与回传要求

1. 推送至 `feat/core-mods-ss-direct-and-ui-polish`，确认 GitHub Actions CI **全绿、0 warnings**。
2. 下载最新 `aarch64` 构建包部署至 `/mnt/sdcard/Frontends/fluxui`（**零写入 `/dev/mmcblk0`**）并重启实机验证。
3. 在本文件末尾回写：PCECD 根因与实机结果、全平台直通排查表、CI Run 链接及实机部署校验（**不要自行合并 PR #70**）。
