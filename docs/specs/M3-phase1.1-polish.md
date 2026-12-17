# Spec: M3 Phase 1.1 — 视觉快修补丁（基于 Phase 1 快照审阅）

- **Branch**: `feat/ui-polish-m3`
- **Owner**: `Antigravity`
- **Snapshots Path**: `docs/snapshots/m3-phase1/`（原地覆盖更新这 6 张 1024×768 PNG）
- **Constraints**: 不改变 `docs/HARDWARE_QUIRKS.md` 任何真机契约；`cargo test --workspace` 零警告；不破坏 `aarch64` CI 构建与 zip 打包结构。

## 1. 背景

M3 Phase 1（`efbb380`）的模块拆分、CI Run #20 与整体「极简杂志 × `linkSlot`」气质已通过 `Gemini-Web` 验收。本轮为短平快的视觉精修补丁，仅修复 `docs/snapshots/m3-phase1/` 实图审阅中发现的 4 处像素级瑕疵。

## 2. 修复清单

### 2.1 `disc` 启动动效旋转元素遮挡文字（必改）
- 对应快照：`05-launch-disc.png`
- 问题：盘面 3 个旋转蓝色圆点直接压在 `PlayStation` 与 `最终幻想 VII 国际版` 文字上。
- 要求：
  - 将旋转高光/刻度弧移到**外圈半透明轨道带**（严格避开标签文字所在半径区间）。
  - 中心标签文字保持清晰无遮挡，可增加极细内环描边区分“数据轨道”与“印刷标签区”。

### 2.2 平台网格对比度、分页提示与长名截断（必改）
- 对应快照：`03-platform-grid.png`
- 问题：
  1. 选中态 `Game Boy Advance` 在实心蓝紫底上使用深色字，对比度偏低发闷。
  2. 右上角显示 `22 个平台`，当前仅露出 4×4 = 16 张卡片，底部/右侧无分页或滚动提示。
  3. `Super Famicom / S...`、`Mega Drive / Gene...` 长英文名在 `/` 后截断生硬。
- 要求：
  - 选中态文字改为高对比浅白字（`#FFFFFF` 或按背景亮度自适应），保证一眼聚焦。
  - 增加清晰的分页/滚动提示（如右上角或底部微弱页码 `1 / 2 页` 与右侧细滚动条指示器）。
  - 网格卡片主标题优先取短名/去掉冗余斜杠后缀（例如 `Super Famicom`、`Mega Drive`），避免半截单词省略号。

### 2.3 卡带剪影标题换行与 `cart` 插槽质感（必改）
- 对应快照：`01-dark-main.png`、`02-paper-main.png`、`04-launch-cart.png`
- 问题：
  1. 卡带标签区内 `恶魔城：晓月圆舞...` 单行截断且左右留白偏紧。
  2. `04-launch-cart.png` 底部纯黑插槽矩形边缘略生硬，且右侧能看到背景 `圆舞曲 (中文典藏版)` 透出。
- 要求：
  - `silhouettes.rs` 内卡带标签标题支持 **最多 2 行居中换行**（超长再省略）并增加水平内边距。
  - `launch_fx.rs` 的 `cart` 动效提高背景压暗遮罩不透明度（避免背景大字抢戏），并为插槽上沿补一条细腻的强调色/微亮金属槽唇线，增强“插入卡槽”立体感。

### 2.4 `arcade` 遮罩压暗与暗色列表可读性微调（建议）
- 对应快照：`06-launch-arcade.png`、`01-dark-main.png`
- 要求：
  - `arcade` 启动动效略微提高背景压暗遮罩（`0.78–0.85` 区间），避免灯箱右侧透出 `al Slug 3)` 残字。
  - `Editorial Dark` 主界面未选中游戏标题略微提亮一档（如接近 `#9BA5B7`），提升 4:3 掌机小屏扫读效率。

## 3. 验收标准（DoD）

- [ ] 上述 4 项修复完成，`cargo test --workspace` 零警告通过。
- [ ] `--dump-frame docs/snapshots/m3-phase1` 重新生成并覆盖提交 6 张 1024×768 PNG。
- [ ] `GitHub Actions` `Build Pocket AIS (aarch64)` CI 通过。
- [ ] 在 `docs/HANDOFF.md` 回填结果并将 `Current Owner` 切回 `Gemini-Web`。
