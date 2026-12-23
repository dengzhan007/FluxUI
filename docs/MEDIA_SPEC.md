# FluxUI 媒体资源规范（Pocket AIS 1024×768）

本文档明确 FluxUI 在 TF 卡 `/mnt/sdcard` 上的游戏封面（卡带贴纸 / 光盘盘面 / 街机屏幕）、中文标题与简介、背景音乐（BGM）、界面音效（SFX）与天马 G（Pegasus-G）整合包的目录与格式规范。

## 1. 游戏封面（实体卡带 / 光盘 / 街机框体适配规范）

FluxUI 的默认封面展示为**实体化媒体渲染**（`silhouettes.rs`），封面并非全屏铺满，而是直接印制在**卡带凹槽贴纸**、**旋转光盘盘面**或**街机框体 CRT 屏幕**中，让每个游戏呈现真实卡带/光盘质感（仅在切换为「纯封面」样式时才按原图居中适应显示）。

- **标准目录**：`/mnt/sdcard/Roms/<平台ROM目录名>/Imgs/<ROM文件名不含后缀>.<后缀>`
  - 示例：ROM 为 `/mnt/sdcard/Roms/GBA/zelda_minish.gba`，封面为 `/mnt/sdcard/Roms/GBA/Imgs/zelda_minish.png`（同时兼容 `gamelist.xml` 指定的相对路径）。
- **支持格式**：`png`、`jpg`、`jpeg`（单张建议 `< 300 KB`，保证 60 FPS 翻页零卡顿）。
- **按实体载体分类的精确比例与构图建议**（均按居中裁剪铺满 `cover` 方式映射）：

| 实体载体 | 适用平台 | 渲染贴图区比例 | 推荐像素尺寸 | 真实质感构图要点 |
| :--- | :--- | :--- | :--- | :--- |
| **宽扁掌机卡带** (`WideHandheld`) | GBA / WS / WSC / NGP / NGPC / GG / Lynx / PokéMini | **`1.44 : 1`**（约 `3:2` 横版） | `600×420` | 左上角有紧凑平台徽标胶囊（如 `GBA`），Logo/人物重心宜放中偏下 |
| **经典竖版掌机卡带** (`ClassicHandheld`) | GB / GBC / VB / PICO-8 / NDS / 3DS | **`0.92 : 1`**（近方微竖） | `488×528` 或 `500×540` | 贴近真实 GB/GBC 卡带正面贴纸，四边留 `~8%` 出血防止圆角裁切标题 |
| **家用机卡带** (`ConsoleCart`) | FC / SFC / MD / N64 / PCE / Atari 等 | **`0.98 : 1`**（近 `1:1` 方版） | `512×512` | 优先使用卡带贴纸或近正方形盒封，避免过长竖图导致上下裁切过多 |
| **光盘盘面** (`Disc`) | PS1 / PSP / SS / DC / PCECD / SegaCD / 3DO / NeoGeoCD / PC-FX | **`1 : 1`**（圆形旋转裁剪） | `512×512` 或 `600×600` | **四角裁为圆形，正中央 `~30%` 直径为中心轴环与圆孔**；使用真实光盘盘面图（Disc Art）或主体避开正中圆孔的封面效果最逼真 |
| **街机框体屏幕** (`Arcade`) | FBNeo / MAME / NeoGeo / CPS1-3 / NAOMI | **`1.63 : 1`**（约 `16:10` 横版） | `640×400` 或 `640×480` | 内嵌带微扫描线的街机 CRT 屏幕，推荐使用游戏标题画面（Title Screen）或横版实机截图 |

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
        ├── boxFront.png     # 优先取 boxFront，其次 screenshot / titlescreen / logo
        └── ...
```

导入时自动复制 ROM 到 `/mnt/sdcard/Roms/<PLAT>/`、提取封面到 `/mnt/sdcard/Roms/<PLAT>/Imgs/`，并将中文标题与简介合并写入 `pegasus_meta.json`（默认不覆盖已存在文件，可选强制覆盖）。
