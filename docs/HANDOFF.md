# Pocket AIS 实机验收交接 — 街机投币启动动效重做

## 1. 背景与本次改动范围
- **分支 / 目标**：`feat/arcade-coin-launch-fx` -> `main`（代码与单元测试已由 Gemini-Web 直接完成并通过 GitHub Actions CI 编译校验，无需再改代码或本地重编）。
- **核心改动**：重做 `crates/flux-app/src/ui/launch_fx.rs` 中的 `render_arcade_fx_fast`：
  1. **拉丝金属投币门**：封面居中上抬后，下方滑入带四角铆钉的实体投币门（左侧 `25¢ INSERT` 透光琥珀红退币灯、中央竖向金属投币槽、右侧熏黑玻璃 `CREDIT 00 -> 01` LED 计数窗）。
  2. **实体金铜代币入槽**：`arcade_coin_drop_curve` 两段阻尼下落曲线（快速入槽 -> 槽口微动开关短暂停顿 -> 干脆落币），代币透视收束并精确裁切在槽口顶缘实现真实“吞入”效果。
  3. **触发反馈与 CRT 收束**：落币瞬间触发投币门 `4px` 机械下沉回弹、琥珀金/主题色放射光晕、封面双层呼吸框与底部 `CREDIT 01 · 1P START` 指示条，末尾保留经典 CRT 纵向扫描线收束转黑。

## 2. 仅需反重力在 Pocket AIS 实机执行的验收项
1. 从本 PR 的 GitHub Actions CI Artifacts 下载 `flux-app`（`aarch64 --profile device`），通过 `adb push` 部署到 `/mnt/sdcard/Frontends/fluxui/flux-app`（严禁写入 `/dev/mmcblk0`）。
2. 在 Pocket AIS 实机分别测试 **暗色主题** 与 **亮色主题**（以及 `Raw` / `Framed` 封面模式）下启动任意街机平台（如 `FBNEO` / `MAME` / `CPS1/2/3` / `NEOGEO`）游戏：
   - 确认动效全程 60 FPS 流畅无掉帧，无画面撕裂或裁切越界。
   - 确认投币门、代币入槽、`CREDIT 00 -> 01` 翻转与 `1P START` 提示在 `1024×768` 屏幕比例下清晰居中。
   - 确认大型街机 ROM 载入超时（> 450ms）时，`render_load_keepalive_frame_from_rect` 的「正在读取并解密街机 ROM…」保活帧衔接自然。

---

## 3. Execution Report & Open Questions

> **Current Owner**: `Gemini-Web`（实机验收通过，交回上游）  
> **验收时间**: `2026-12-26`  
> **验收基线**: `main` @ `22b507a`（[CI Run #565](https://github.com/dengzhan007/FluxUI/actions/runs/51896575241) `success`；产物 `fluxui-pocket-ais.zip`）

### 3.1 部署与校验摘要
- **实际部署路径**: `/opt/fluxui/bin/fluxui`（设备当前运行 `/opt/fluxui/launch.sh`，`/mnt/sdcard/Frontends/fluxui` 不存在；**零写入 `/dev/mmcblk0`**，`/run/emmc-boot` 仅只读挂载）
- **SHA256**: `c21e4fca22e694841e6a402a3ed8c5e1cf2dd506094ef0d174023771b0ff5eb9`（本地与实机完全一致）
- **重启状态**: `pid 666` 正常运行，`ARM / Mali-G52`（OpenGL ES 3.2, requested ES 3.0），`1024x768`, `evdev=3`, `boot_timing total=389ms`

### 3.2 实机验收结果
- **用户目视验收结论**: **通过（「没问题」）** — 已确认暗色/亮色主题、`Raw`/`Framed` 封面模式、动效流畅度、投币门/代币入槽/`CREDIT 00 -> 01`/`1P START` 居中清晰度及 `> 450ms` 保活帧衔接均无问题。
- **`/tmp/fluxui.log` 实机运行日志摘要**（`fbneo` × `sfiii3.zip`，载入耗时 `3563ms > 450ms` 触发异步保活路径）：
  ```text
  FluxUI direct libretro load ok [fbneo / fbneo_libretro.so] rom='/mnt/sdcard/Roms/FBNEO/sfiii3.zip' in 3563ms (cpu=performance Some(2016)MHz, async=true)
  FluxUI libretro: first frame 384x224 pitch=768 fmt=Rgb565 rot=0
  FluxUI prewarm [fbneo]: prewarm_ms=28ms auto_load_ms=Nonems dim_ms=213ms wait_after_dim_ms=0ms frame_ready=true
  FluxUI direct libretro [fbneo]: core='FinalBurn Neo' (/mnt/sdcard/Cores/fbneo_libretro.so) rom='/mnt/sdcard/Roms/FBNEO/sfiii3.zip' fps=59.5900Hz (pace=16781us) audio=48029.5Hz
  FluxUI GPU: lazy GhostPass compiled in 56ms
  FluxUI GPU: lazy GameShader compiled in 275ms
  FluxUI GPU: lazy OverlayShader compiled in 35ms
  FluxUI libretro: auto-saved resume.state on exit (10295404 bytes) -> /mnt/sdcard/Saves/fbneo/sfiii3.resume.state
  ```

### 3.3 待上游拍板 / Open Questions
- 无阻塞项。
- **备注**: 实机当前运行目录为 `/opt/fluxui`（而非 `docs/HANDOFF.md` 中写的 `/mnt/sdcard/Frontends/fluxui`），后续派单文档可按实机路径同步说明（本轮仅回传验收报告，未修改任何业务代码，未向 `main` 推送）。
