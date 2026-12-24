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
