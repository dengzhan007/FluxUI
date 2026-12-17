# FluxUI 需求清单 (`docs/BACKLOG.md`)

记录已确认但暂未排入当前迭代的功能想法与后续里程碑。

## 待办 / P1 体验项

- [ ] **界面内自由调整字号设置（`font_scale`）**：
  - 背景：当前 `M3` 掌机默认字号基线已在 Pocket AIS 实机确认舒适（`list_ratio = 0.55`、`visible_rows = 6`、3×4 平台网格），`ThemeScheme.font_scale`（钳制 `0.80..=1.60`）已就绪。
  - 目标：在前端设置页/快捷菜单内提供实时调整字号的档位或滑块（例如 `紧凑 0.85` / `标准 1.00` / `大字 1.15` / `特大 1.30`），持久化保存到用户配置并覆盖主题默认值，无需手改 `scheme.toml`。
- [ ] **卡带/平台无图封面进一步美化**：后续支持 Mod 主题自定义剪影样式或色板。
- [ ] **主题包与 Mod 示例文档**：整理一份面向社区的 `scheme.toml` / `mod.toml` 字段速查。

## 里程碑路线图

- **M1 / M2（已合入 `main` @ `75d1ef11`）**：Mali-G52 GLES2 KMSDRM 显示、Linux `evdev` 全按键、`boot-cjk.ttc` 中文字体、22 平台目录、UART1 摇杆灯 7 色 + 彩虹 + 同色亮度脉冲。
- **M3 Phase 1 / 1.1 / 1.2 / 1.3（已合入 `main` @ `1f3536a7`）**：极简杂志 × `linkSlot` UI、`Editorial Dark` / `Editorial Paper` 主题、`cart`/`disc`/`arcade` 启动动效、`sdl2/*` 与 `ui/*` 模块拆分、`--dump-frame` 快照闭环、掌机大字号基线与 3×4 大卡网格。
- **M3 Phase 2（进行中 → `feat/m3-phase2-audio-led`）**：轻量音频（UI 音效 + 可选 BGM）与 `/run/baseos-led.sock` 20–30 Hz 摇杆灯律动联动。
- **M4（规划中）**：`flux-web` 局域网管理端（`linkSlot` 风格）与 `LinkSave` / WebDAV 云存档 `LaunchHook` 集成。
