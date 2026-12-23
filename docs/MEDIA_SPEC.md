# FluxUI 媒体资源规范（主动兼容天马 G 整合包素材）

本文档明确 FluxUI 在 TF 卡 `/mnt/sdcard` 上的游戏封面（实体卡带 / 光盘 / 街机框体）、中文标题与简介、背景音乐（BGM）、界面音效（SFX）与天马 G（Pegasus-G）整合包的兼容规范。

## 1. 游戏封面（直接复用天马 G `boxFront` 素材，实体外壳自适应比例）

FluxUI 默认将游戏封面渲染为**实体卡带贴纸**、**旋转光盘盘面**或**街机框体 CRT 屏幕**（非全屏壁纸）。为了直接复用现成的**天马 G（Pegasus-G）整合包**素材而无需人工二次裁切，FluxUI 主动适配天马 G 的自然盒装比例：

- **标准目录**：`/mnt/sdcard/Roms/<平台ROM目录名>/Imgs/<ROM文件名不含后缀>.<后缀>`
  - 示例：ROM 为 `/mnt/sdcard/Roms/GBA/zelda_minish.gba`，封面为 `/mnt/sdcard/Roms/GBA/Imgs/zelda_minish.png`（也兼容 `gamelist.xml` 相对路径）。
- **支持格式**：`png`、`jpg`、`jpeg`、`webp`（天马 G 常见 `boxFront.jpg` / `boxFront.png` 宽度 `400–800 px`，单张建议 `< 350 KB` 以保证 60 FPS 翻页零卡顿）。
- **实体外壳按原图比例自适应规则（`silhouettes.rs`）**：

| 天马 G 常见 `boxFront` 原图比例 | 典型平台素材 | FluxUI 实体外壳自适应渲染 | 复用效果 |
| :--- | :--- | :--- | :--- |
| **竖版盒封 / 海报**（约 `0.65:1` – `0.85:1`，如 `2:3` / `3:4`） | FC 美版、MD、SFC 日版竖盒、PSP 盒封、街机传单（Flyer） | 卡带外壳自动拉高为**经典竖版卡带**；街机自动切换为**纵版 TATE 街机框体** | 标题与主体人物完整显示，零上下大面积裁切 |
| **正方盒封**（约 `0.90:1` – `1.12:1`，如 `1:1`） | PS1 / DC / SS CD 盒、GB / GBC、GBA 美版方盒、PCE、NDS | 卡带呈**标准方正卡带**；光盘平台直接贴合 **`1:1` 圆形旋转光盘盘面**（注意正中 `~30%` 直径为轴环与圆孔） | 完美贴合，还原实体卡带与 CD 盘面 |
| **横版盒封 / 截图**（约 `1.25:1` – `1.65:1`，如 `4:3` / `3:2`） | GBA 日版横盒、N64、SFC 美版横盒、FC 日版横盒、街机标题截图 | 卡带外壳自动展宽为**宽扁横版卡带**；街机保持**经典横屏 CRT 框体** | 横版构图完整铺满贴纸槽 / 街机屏幕 |

> 注：若同一平台混有竖盒、方盒、横盒（例如 GBA 同时有日版横盒与美版方盒），FluxUI 会按**每张封面自身的宽高比**逐游戏动态调整卡带贴纸槽与外壳比例，无需用户统一尺寸。

## 2. 中文标题与游戏简介（Metadata）

- **天马 G 兼容元数据**：`/mnt/sdcard/Roms/<平台ROM目录名>/pegasus_meta.json`（由 FluxUI 天马 G 导入器自动生成，扫描器 `scanner.rs` 自动读取），按 ROM 文件名（不含后缀）索引：
  ```json
  {
    "zelda_minish": {
      "title": "塞尔达传说 缩小帽",
      "description": "经典掌机动作冒险作品。",
      "developer": "Capcom",
      "genre": "动作冒险",
      "release": "2004-11-04"
    }
  }
  ```
- **简介排版建议**：纯 UTF-8 文本，段落间用空行分隔，建议控制在 120 字以内，便于主界面详情区一屏完整阅读。

## 3. 背景音乐（BGM）

- **标准目录**：`/mnt/sdcard/Bgm/`
- **音量机制**：设置中仅提供「背景音乐」开关（`开 / 关`）；开启后自动跟随系统总音量（RK817 主功放音量）同步调节。
- **匹配优先级**（不区分大小写，支持 `.ogg` / `.mp3` / `.wav`）：
  1. `/mnt/sdcard/Bgm/<platform_id>.{ogg,mp3,wav}`（分平台专属 BGM，如 `gba.ogg`、`ps1.mp3`）
  2. `<当前主题Mod目录>/bgm/<platform_id>.{ogg,mp3,wav}`
  3. `/mnt/sdcard/Bgm/default.{ogg,mp3,wav}`（全局默认 BGM）
- **推荐编码**：`OGG Vorbis` 或 `MP3`，`44.1 kHz` 立体声，`128–192 kbps`（自动循环，切平台 350ms 淡入淡出）。

## 4. 界面按键音效（SFX）

- **标准目录**：`/mnt/sdcard/Sounds/`
- **预设选择**：`preset.txt`（支持热重载）
- **自定义覆写**：放入 `<kind>.wav`（单声道或立体声 `44.1 kHz` PCM WAV，单条 `< 200ms`），支持按键名：`tick`、`confirm`、`back`、`tab`、`launch`、`error`。

## 5. 天马 G（Pegasus-G）整合包导入目录结构

待导入的单个平台源目录（可放在 `/mnt/sdcard/Import/<平台>/` 或通过 Web 页指定路径）需包含：

```text
<source_dir>/
├── metadata.pegasus.txt     # 或 metadata.txt（UTF-8，支持 BOM 与多行 description）
├── <游戏ROM文件>            # 支持 file: 与 files: 字段
└── media/
    └── <ROM文件名不含后缀>/
        ├── boxFront.jpg     # 支持 boxFront / boxfront / screenshot / titlescreen / logo
        ├── logo.png         # （可选）
        └── ...
```

导入时自动复制 ROM 到 `/mnt/sdcard/Roms/<PLAT>/`、直接提取原图封面到 `/mnt/sdcard/Roms/<PLAT>/Imgs/`（零缩放损画质），并将中文标题与简介合并写入 `pegasus_meta.json`（默认不覆盖已存在文件，可选强制覆盖）。
