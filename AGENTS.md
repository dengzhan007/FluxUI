# FluxUI 双 AI 协作宪章 (`AGENTS.md`)

FluxUI 采用 **Gemini-Web（上游架构/验收）+ Antigravity（本地主程/验证）** 双 Agent 异步协作模式，所有需求、硬件约束、执行记录与验收结论均通过本仓库内的文档串行交接。

## 1. 角色分工与边界（70/30 协作策略）

为最大化利用宽裕配额与 GitHub Actions CI 兜底，采用 **Gemini-Web 负责 70%（架构 + 轻量改动）、Antigravity 仅在 30% 重活出手** 的分工：
- **Gemini-Web（日常主推）**：架构/Spec/文档；小范围代码修改（调字号、调配色、改 `platforms.toml`、修单文件小 bug），提交后由 GitHub Actions 跑 `cargo test` 与 `aarch64` 打包验证。
- **Antigravity（“特种兵”）**：仅在以下 3 类重活介入：
  1. 跨多文件的大重构（如拆 2000 行的 `sdl2.rs`/`ui.rs`、接新的复杂 crate 如 `cpal` / `axum` / `mlua`）；
  2. GitHub CI 编不过、需要本地高频 `cargo test` 排查的复杂 Rust 借用/类型报错；
  3. 需要本地跑 `--dump-frame` 出视觉快照，或后续 M4 `flux-web` 本地启服务浏览器联调。
  - **省 Token 铁律**：每次派 Antigravity 出快照时，指令必须附带：“跑完 `--dump-frame` 确认 6 个文件生成后直接提交推送，不要 `read_file` 看图片，留给网页版验收”。

### Gemini-Web（上游架构师 / 产品与视觉顾问 / 硬件契约守护者 / PR 验收官）
- 负责维护 `docs/HARDWARE_QUIRKS.md` 中的 Pocket AIS & BaseOS 真机契约与红线。
- 负责撰写/更新迭代任务单 `docs/specs/*.md`，明确架构方向、视觉语言、交互细节与验收标准（DoD）。
- 负责通过 `docs/HANDOFF.md` 派单、审查 Antigravity 提交的 PR diff 与 1024×768 渲染快照，并给出验收或返工意见。
- **禁止**：在 `Antigravity` 持球期间直接修改同一分支下的 `crates/` 业务源码；未经用户明确批准擅自合并 PR。

### Antigravity（下游主程 / 重构与验证执行者）
- 负责本地跨 crate 编码、大文件模块拆分（如 `crates/flux-app/src/sdl2.rs`、`crates/flux-app/src/ui.rs`）、桌面端无头渲染快照验证（`--dump-frame <dir>`）、`cargo test` 以及后续 `flux-web` 本地联调。
- 每次迭代必须在 `docs/HANDOFF.md` 指定的 `Active Branch` 上工作，严格遵守 `docs/HARDWARE_QUIRKS.md` 的全部真机不变量。
- **禁止**：擅自“优化”或删除 `docs/HARDWARE_QUIRKS.md` 标记的真机兼容逻辑（如 GLES2 上传路径、双缓冲 `dirty_frames = 2`、Linux `evdev` 直读、非阻塞 UDP LED 调用等）；禁止直接向 `main` 推送代码；禁止向掌机内部 eMMC `/dev/mmcblk0` 写入任何数据。

## 2. 防冲突铁律与持球交接流程

同一时刻只能有一个 Agent 持球（以 `docs/HANDOFF.md` 的 `Current Owner` 为唯一权威状态）：

1. **派单（`Gemini-Web` → `Antigravity`）**：
   - `Gemini-Web` 编写或更新 `docs/specs/<phase>.md`。
   - 更新 `docs/HANDOFF.md` 中的 `Active Branch`、`Active Spec` 与 `Dispatch Notes`。
   - 将 `Current Owner` 改为 `Antigravity` 并提交推送。
2. **执行与回传（`Antigravity` → `Gemini-Web`）**：
   - `Antigravity` 拉取最新 `Active Branch`，完整阅读 `AGENTS.md`、`docs/HARDWARE_QUIRKS.md`、`docs/HANDOFF.md` 与 `Active Spec`。
   - 完成代码实现、模块拆分与本地验证（含单元测试与桌面端 1024×768 PNG 渲染快照）。
   - 在 `docs/HANDOFF.md` 的 `Execution Report & Open Questions` 区域回填：改动摘要、验证命令与结果、关键 PNG 快照路径或链接、PR 链接，以及任何需要上游拍板的问题。
   - 将 `Current Owner` 改回 `Gemini-Web` 并推送分支/更新 PR。
3. **验收与下一轮**：
   - `Gemini-Web` 审阅 diff、CI 状态与快照，决定验收合并（交由用户确认）或在下一张 spec 中给出精修项。

## 3. 工程质量与 CI 红线

每次提交前必须保证：
- `cargo test --workspace` 全量通过且 **零警告**（Zero warnings）。
- 不得破坏 `.github/workflows/ci.yml` 中的 `aarch64-unknown-linux-gnu` 交叉编译（`cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app`）以及 `dist/fluxui-pocket-ais.zip` 打包结构：
  - `fluxui/bin/fluxui`
  - `fluxui/config/platforms.toml`
  - `fluxui/baseos-frontend.conf`
  - `fluxui/profiles/pocket-ais.conf`
  - `fluxui/launch.sh`
- 任何面向桌面调试的新增工具/字体回退/PNG 导出功能，必须保证在 Pocket AIS `aarch64` 交叉编译下不引入重型 C 依赖、不破坏零依赖静态/动态库加载原则。
- 面向真机的 PowerShell 调试命令保持单行、单引号风格（如 `adb shell '...'`）。

## 4. 双仓单一真相源（SSOT）硬性规定

- **唯一待办文档**：`FluxOS` 与 `FluxUI` 双仓所有待办、功能规划与已完成归档**只看且只改** [`dengzhan007/FluxOS/docs/TODO.md`](https://github.com/dengzhan007/FluxOS/blob/main/docs/TODO.md)。禁止在本仓库 `docs/BACKLOG.md` 或其它文档中另起、维护待办。
- **唯一实机交接文档**：所有 Pocket AIS 实机部署与验收交接单**只看且只改** [`dengzhan007/FluxOS/docs/HANDOFF.md`](https://github.com/dengzhan007/FluxOS/blob/main/docs/HANDOFF.md)。
