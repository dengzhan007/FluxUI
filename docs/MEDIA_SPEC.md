# FluxUI 媒体资源规范（Pocket AIS 1024×768）

本文档明确 FluxUI 在 TF 卡 `/mnt/sdcard` 上的游戏封面、中文标题/简介、背景音乐（BGM）、界面音效（SFX）与天马 G（Pegasus-G）整合包的目录与格式规范。

## 1. 游戏封面（Boxart / Cover）

- **标准目录**：`/mnt/sdcard/Imgs/<平台ROM目录名>/<ROM文件名不含后缀>.<后缀>`
  - 示例：ROM 为 `/mnt/sdcard/Roms/GBA/zelda_minish.gba`，封面为 `/mnt/sdcard/Imgs/GBA/zelda_minish.png`。
- **支持格式**：`png`、`jpg`、`jpeg`、`webp`（优先推荐 `png` 或高质量 `jpg`）。
- **推荐尺寸与比例**（适配 `1024×768` 4:3 屏幕及画廊/分栏两种模式）：
  - 竖版/方版盒装封面（GB/GBA/PS1/FC 等）：长边 `480–720 px`（单张建议 `< 300 KB`，避免解码卡顿）。
  - 横版盒装封面（SFC/N64/街机等）：宽 `560–720 px`。
  - 支持带透明通道的 `png`（用于「纯封面」展示样式）。

## 2. 中文标题与游戏简介（Metadata）

- **天马 G 兼容元数据**：`/mnt/sdcard/Roms/<平台ROM目录名>/pegasus_meta.json`（由 FluxUI 天马 G 导入器自动生成或手动维护），按 ROM 文件名（不含后缀）索引：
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
        ├── boxFront.png     # 优先取 boxFront，其次 screenshot / titlescreen / logo
        └── ...
```

导入时自动复制 ROM 到 `/mnt/sdcard/Roms/<PLAT>/`、提取封面到 `/mnt/sdcard/Imgs/<PLAT>/`，并将中文标题与简介合并写入 `pegasus_meta.json`（默认不覆盖已存在文件，可选强制覆盖）。
