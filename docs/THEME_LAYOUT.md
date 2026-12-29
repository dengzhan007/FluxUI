# FluxUI 自由排版主题开发规范 (`layout.toml`)

FluxUI 的主题系统支持**完全自由排版**的声明式布局引擎。主题作者不再受限于固定的“左列表 + 右封面”双栏框架，可以通过 `layout.toml`（或内嵌在 `scheme.toml` 中的 `[layout]`）自由摆放任意图层、坐标、尺寸、层级（`z_index`）、自定义图片、动态文字、封面墙网格（`grid`）或横排画廊轮播（`carousel`）。

- **完全向后兼容**：不提供 `layout.toml` 的旧主题继续使用默认的编辑部双栏（Scheme D 无框光带）渲染器。
- **内置参考示例**：系统设置 → 主界面 → 主题切换中的 **`封面画廊 (自由排版)`** (`cover-gallery`) 100% 由声明式布局驱动，不依赖任何硬编码界面分支。
- **系统弹窗托管**：平台网格（`Y`）、系统设置（`BACK`）、全库搜索（`X`）、快捷菜单（`START`）、游戏详情、攻略阅读器、云同步进度、电源菜单和音量 OSD 始终由引擎自动叠加在最上层，主题只需专注主界面设计。

---

## 1. 主题目录结构

将主题文件夹放入 `/mnt/sdcard/Mods/<你的主题名>/`（或包内 `themes/<你的主题名>/`）：

```text
my-retro-theme/
├── scheme.toml          # 主题元信息与配色方案（必填）
├── layout.toml          # 自由排版声明文件（可选，有它即启用自由排版）
├── font.ttf             # 主题自带字体（可选，支持 .ttf/.otf/.ttc）
└── assets/              # 主题任意自定义素材（PNG / JPG）
    ├── frame.png
    ├── bg_default.png
    └── banner_gba.png   # 可配合 "{platform}" 动态按平台切换
```

---

## 2. `scheme.toml` 示例

```toml
id = "my-cover-wall"
name = "封面墙示例"
variant = "dark"               # dark / light
bg_color = "#0B0E14"
bg_bottom = "#07090D"
surface_color = "#1A202D"
card_color = "#131720"
text_primary = "#F4F6FA"
text_muted = "#8B96AC"
accent_color = "#38BDF8"
divider_color = "#262E3F"
badge_bg = "#232A39"
badge_text = "#DCE4F2"
ambient_glow = 0.16
card_radius = 16
shadow_strength = 0.42
# layout_file = "layout.toml"  # 可省略，引擎会自动查找同目录 layout.toml
```

---

## 3. `layout.toml` 顶层字段

```toml
version = 1
base_width = 1024      # 设计稿参考宽度（默认 1024，自动按比例映射到屏幕）
base_height = 768      # 设计稿参考高度（默认 768）
ambient_glow = true    # 是否叠加平台强调色环境光晕
```

所有元素写在 `[[elements]]` 数组中，渲染时按 `z_index` 从小到大稳定排序（值相同则按声明顺序绘制）。

每个元素均支持以下通用字段：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 可选标识，便于阅读和调试 |
| `type` | string | 元素类型（见下表 12 种） |
| `rect` | `[x, y, w, h]` 或 `{ x, y, w, h }` | 参考坐标系下的位置和尺寸 |
| `z_index` | int | 绘制层级，默认 `0` |
| `visible` | bool | 是否显示，默认 `true` |
| `fill` | color | 填充色（支持颜色令牌或 `#RRGGBB` / `#AARRGGBB`） |
| `gradient_to` | color | 渐变终点色（配合 `gradient_dir` 使用） |
| `gradient_dir` | `none` / `horizontal` / `vertical` | 线性渐变方向 |
| `stroke` | color | 1px 描边色 |
| `radius` | int | 圆角半径（像素） |
| `alpha` | float | 整体透明度乘数 `0.0..=1.0`，默认 `1.0` |
| `shadow` | bool | 是否绘制柔和投影 |

---

## 4. 支持的 12 种组件 (`type`)

| `type` | 作用 | 专属常用属性 |
| --- | --- | --- |
| `wallpaper` | 壁纸层（自动读取全局/平台专属/内置壁纸） | `dim` (`0.0..=0.95` 暗化遮罩，省略则跟随用户设置)、`radius` |
| `rect` | 矩形 / 卡片 / 分割线 / 渐变遮罩层 | `fill`, `gradient_to`, `gradient_dir`, `stroke`, `radius`, `alpha`, `shadow` |
| `image` | 主题自定义 PNG/JPG 图片层 | `src`（支持 `{platform}` 占位符，如 `assets/banner_{platform}.png`）、`fallback_src`、`fit` (`contain`/`cover`)、`radius` |
| `text` | 动态模板文字 | `text`（见第 6 节变量）、`font_size`、`color`、`align` (`left`/`center`/`right`)、`max_lines`、`marquee` |
| `category_bar` | 顶部分类标签栏 | `show_brand` (`true`/`false`)、`category_highlight` (`ribbon`/`pill`/`underline`/`text`)、`font_size` |
| `status_bar` | 状态栏（Wi-Fi + 电量 + 时钟） | `font_size` |
| `game_list` | 游戏/目录列表 | `list_style`: `vertical`（竖排列表）/ `grid`（多列封面墙）/ `carousel`（横排画廊轮播）；`visible_rows`、`columns`、`rows`、`gap`、`selection_style` (`ribbon`/`pill`/`outline`/`bar`/`none`)、`bleed_left`、`rapid_scroll_damping`、`show_stars`、`show_badges`、`font_size`、`selected_font_size` |
| `media_stage` | 当前选中游戏的封面 / 实体卡带光盘展示区 | `cover_mode` (`auto`/`framed`/`raw`)、`show_suspended_badge` |
| `platform_icon` | 当前平台主机图标（优先 `/mnt/sdcard/PlatformIcons/<id>.png`，缺省回退矢量图标） | `fill`, `radius` |
| `spec_plate` | 3 列游玩统计（游玩时长 / 次数 / 运行核心）+ 硬件规格水印 | `show_hardware_spec`、`show_backdrop` |
| `key_hints` | 底部手柄按键提示栏 | 自动按宽度自适应裁剪 |
| `suspended_pill` | 后台挂起游戏胶囊（`HOME` 秒回） | 仅在有挂起游戏时绘制 |

---

## 5. 颜色令牌 (`fill` / `stroke` / `color`)

既可以直接写 `#RRGGBB` 或 `#AARRGGBB`，也可以引用以下动态令牌（自动响应深浅主题与 Web 强调色设置）：

- `"accent"` — 当前生效强调色（跟随平台 / 壁纸主色 / 摇杆灯 / 自定义）
- `"platform"` — 当前平台主题色
- `"bg"` / `"bg_bottom"` — 主题背景顶/底色
- `"card"` / `"surface"` / `"badge"` — 卡片、浮层、胶囊底色
- `"text"` / `"muted"` — 主文字、次要文字色
- `"divider"` / `"hairline"` — 分割线与 1px 细描边色
- `"transparent"` — 全透明

---

## 6. 动态文字变量 (`text`)

`type = "text"` 支持在字符串中自由组合以下占位符：

- 平台：`{platform_name}`, `{platform_id}`, `{platform_upper}`, `{platform_index}`, `{platform_count}`, `{platform_spec}`
- 游戏：`{game_title}`, `{game_index}`, `{game_count}`, `{game_core}`, `{play_time}`, `{play_count}`, `{disc_count}`
- 导航与系统：`{category}`, `{folder}`, `{time}`, `{battery}`, `{theme_name}`, `{web_addr}`

---

## 7. 完整示例：4×2 封面墙 (`layout.toml`)

```toml
version = 1
base_width = 1024
base_height = 768
ambient_glow = true

[[elements]]
id = "bg"
type = "wallpaper"
rect = [0, 0, 1024, 768]
z_index = 0
dim = 0.62

[[elements]]
id = "top-bar"
type = "rect"
rect = [0, 0, 1024, 62]
z_index = 10
fill = "#080B12"
alpha = 0.78

[[elements]]
id = "cats"
type = "category_bar"
rect = [20, 6, 700, 50]
z_index = 20
category_highlight = "pill"

[[elements]]
id = "status"
type = "status_bar"
rect = [724, 6, 276, 50]
z_index = 20

[[elements]]
id = "header-title"
type = "text"
rect = [28, 72, 640, 42]
z_index = 25
text = "{platform_name}  ·  {game_index}/{game_count}"
font_size = 30
color = "text"

[[elements]]
id = "cover-wall"
type = "game_list"
rect = [28, 124, 968, 566]
z_index = 30
list_style = "grid"
columns = 4
rows = 2
gap = 16
radius = 14
selection_style = "outline"
show_stars = true
show_badges = true

[[elements]]
id = "footer-bg"
type = "rect"
rect = [0, 706, 1024, 62]
z_index = 40
fill = "#080B12"
alpha = 0.78

[[elements]]
id = "hints"
type = "key_hints"
rect = [28, 710, 700, 54]
z_index = 50

[[elements]]
id = "suspended"
type = "suspended_pill"
rect = [724, 718, 272, 40]
z_index = 50
```

## 全要素主题一期：动效与弹窗主题化（Motion & Overlays）

除了布局元素外，主题可在 `scheme.toml`（或 `layout.toml` 中的 `[motion]` 覆写）声明全局动效、元素级动画，以及弹窗 / OSD / Toast 样式。

### 1. 全局动效 `[motion]`

```toml
[motion]
page_transition = "slide"     # slide | fade | zoom | none
easing = "ease_out"           # ease_out | linear | ease_in_out | spring | snap
duration_ms = 280             # 可选：覆盖 Full 档翻页时长（40..=1200）
cursor_glide = "smooth"       # smooth | spring | instant
launch_transition = "auto"    # auto | crt | lcd | fade | none
```

### 2. 元素级动画（`[[elements]]` 字段）

任意声明式元素均可选配以下三类动画（受全局「动画速度 = 关」约束）：

- `enter`：切平台/翻页入场动画（`kind`: `none` | `fade` | `slide_up` | `slide_down` | `slide_left` | `slide_right` | `scale`；`delay_ms`、`duration_ms`、`distance_px`）。
- `focus`：焦点强调（适用于 `game_list` / `media_stage`；`kind`: `none` | `glow` | `lift` | `pulse`；`intensity`、`lift_px`）。
- `idle`：常驻微动效（`kind`: `none` | `float` | `breathe` | `shimmer`；`period_ms`、`amplitude`）。

```toml
[[elements]]
id = "hero"
type = "media_stage"
rect = [520, 96, 460, 520]
enter = { kind = "slide_up", delay_ms = 40, duration_ms = 220, distance_px = 24 }
focus = { kind = "glow", intensity = 0.55 }
idle  = { kind = "float", period_ms = 2400, amplitude = 4.0 }
```

### 3. 遮罩 / Toast / OSD / 弹窗主题化（`scheme.toml`）

```toml
[overlay]
scrim_color = "#07090E"
scrim_alpha = 0.82
toast_bg = "card"
toast_border = "accent"
toast_text = "text"
toast_radius = 12
toast_y = 648

[osd]
position = "top"              # top | bottom | top_left | top_right
bg = "card"
track = "surface"
fill = "accent"
border = "accent"
text = "text"
radius = 23
width = 340
height = 46

[dialog]
bg = "card"
border = "hairline"
radius = 18
shadow = 0.55
```
