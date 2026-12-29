# FluxUI 主题包与 Mod 开发速查指南

本文档面向社区主题作者与核心/模拟器打包者，提供 `scheme.toml`（主题配置）与 `mod.toml`（Mod 清单及核心扩展）的完整字段速查、目录规范与可直接复用的示例模板。

---

## 1. 目录结构与安装方式

FluxUI 支持三种扩展形态，均无需重新编译前端：

1. **独立主题包**：放置在 `<FluxUI目录>/themes/<主题目录>/scheme.toml`。
2. **Mod 扩展包**（可同时包含主题、自定义 libretro 核心、独立模拟器启动器）：
   - 扫描路径优先级：
     1. 环境变量 `FLUXUI_MODS_DIR` 指定的目录（未设置时默认为 `<FluxUI目录>/mods/`，即 TF 卡 `Frontends/fluxui/mods/`）
     2. `/mnt/sdcard/Mods/`
   - 每个 Mod 为独立子目录，根目录必须包含 `mod.toml`。
3. **Web 管理台一键安装**：
   - 将包含 `mod.toml` 的目录打包为 `.zip`（支持根目录直接放 `mod.toml` 或单层子目录包裹），在局域网 Web 管理台（`:8080`）的 Mod 管理页上传即可自动解压校验并生效。

推荐目录结构示例：

```text
mods/my-awesome-mod/
├─ mod.toml                  # Mod 清单（必填）
├─ scheme.toml               # 主题配色与布局（可选，由 mod.toml 的 scheme_file 指定）
├─ assets/
│  ├─ font.ttf               # 自定义字体（可选）
│  ├─ bg.png                 # 自定义壁纸（可选，PNG/JPG）
│  └─ bgm.ogg                # 主题背景音乐（可选）
├─ cores/
│  └─ custom_libretro.so     # 自定义 aarch64 libretro 核心（可选）
└─ bin/
   └─ launch_emu.sh          # 独立模拟器启动脚本（可选）
```

> **覆盖与优先级规则**：
> - 主题加载顺序：`内置预设 (Editorial Dark / Editorial Paper)` → `themes/*/scheme.toml` → `已启用的 Mod scheme_file`。相同 `id` 时后者覆盖前者。
> - 核心扩展加载规则：跨目录按 `cores[].id` 去重（先扫描到的生效），仅注册磁盘上实际存在 `core_so` 文件的条目，并按 `priority` 从高到低排序。

---

## 2. `scheme.toml` 主题字段速查

`scheme.toml` 支持**部分填写**（所有字段均有默认值，未填写的字段自动继承 `Editorial Dark` 预设）。

### 2.1 基础元数据

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | `"editorial-dark"` | 主题唯一标识；与内置主题同 ID 可直接覆写内置预设 |
| `name` | `string` | `"Editorial Dark"` | 前端设置页显示的主题名称 |
| `author` | `string` | `"FluxUI"` | 作者名 |
| `variant` | `enum` | `"dark"` | 明暗基调：`"dark"` 或 `"light"`，影响边框对比度与剪影明暗 |

### 2.2 色彩系统（`#RRGGBB` 十六进制）

| 字段 | 类型 | Dark 默认值 | Paper 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `bg_color` | `string` | `"#0D1016"` | `"#F6F4EF"` | 背景渐变顶部颜色 |
| `bg_bottom` | `string` | `"#080A0E"` | `"#ECE8DF"` | 背景渐变底部颜色 |
| `panel_color` | `string` | `"#151922"` | `"#FFFFFF"` | 主容器与弹窗底色 |
| `surface_color` | `string` | `"#1B212E"` | `"#EFECE4"` | 选中行、次级区块底色 |
| `card_color` | `string` | `"#131720"` | `"#FFFFFF"` | 封面展示卡、平台网格卡片底色 |
| `text_primary` | `string` | `"#F4F6FA"` | `"#171A21"` | 主标题与游戏名称文字色 |
| `text_muted` | `string` | `"#8B96AC"` | `"#6C7280"` | 次要说明、统计与提示文字色 |
| `accent_color` | `string` | `"#38BDF8"` | `"#0284C7"` | 全局高亮与焦点强调色 |
| `badge_bg` | `string` | `"#232A39"` | `"#E6E1D6"` | 标签/胶囊背景色 |
| `badge_text` | `string` | `"#DCE4F2"` | `"#2A303D"` | 标签/胶囊文字色 |
| `divider_color` | `string` | `"#262E3F"` | `"#DBD5C9"` | 分割线颜色 |

### 2.3 材质、圆角与氛围

| 字段 | 类型 | Dark 默认值 | Paper 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `ambient_glow` | `f32` | `0.22` | `0.14` | 平台主题环境光晕强度（建议 `0.0..=1.0`） |
| `shadow_strength` | `f32` | `0.45` | `0.16` | 卡片与弹窗投影强度（`0.0..=1.0`） |
| `hairline_alpha` | `f32` | `0.14` | `0.12` | 细描边透明度（`0.0..=1.0`） |
| `card_radius` | `i32` | `18` | `18` | 大卡片与弹窗圆角半径（px） |
| `item_radius` | `i32` | `11` | `11` | 列表选中项与胶囊圆角半径（px） |

### 2.4 无图封面剪影与自定义色板

当游戏无封面图片时，FluxUI 会自动绘制程序化矢量介质剪影（卡带 / 光盘 / 街机），并在平台网格卡片右侧展示迷你媒体徽章。

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `silhouette_style` | `enum` | `"tactile"`（Paper 为 `"paper_print"`） | 剪影视觉风格（见下表） |
| `silhouette_shell_color` | `string`（可选） | 无 | 覆盖卡带外壳 / 街机机身底色（`#RRGGBB`） |
| `silhouette_label_color` | `string`（可选） | 无 | 覆盖卡带贴纸 / 海报内衬底色（`#RRGGBB`） |
| `silhouette_accent_color` | `string`（可选） | 无 | 全局剪影点缀色回退值（`#RRGGBB`） |
| `[silhouette_palette]` | `table`（可选） | `{}` | 分平台点缀色映射，键为平台 `id`（大小写不敏感），值为 `#RRGGBB` |

`silhouette_style` 可选值：
- `"tactile"`：**实体卡带** — 硬件拟物风（按平台区分宽屏掌机卡带、顶部缺角经典掌机卡带、侧槽主机卡带，以及光盘折射环、街机灯箱与操控台）。
- `"minimal"`：**极简海报** — 干净的杂志风排版卡片与醒目主题色标尺。
- `"retro_neon"`：**复古霓虹** — 高对比暗底 + 双层霓虹描边 + CRT 扫描线纹理。
- `"paper_print"`：**纸质典藏** — 档案印刷封套质感、双层内框与印章式平台徽记。

> **点缀色解析优先级**：`silhouette_palette[platform_id]` ＞ `silhouette_accent_color` ＞ 平台在 `config/platforms.toml` 中的 `theme_color`。  
> 若用户在前端设置页手动指定了全局 `silhouette_style`（保存在 `user.toml`），用户偏好优先于主题默认值。

### 2.5 布局几何与交互表现

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `list_ratio` | `f32` | `0.55` | 左侧游戏列表占 1024px 屏宽的比例 |
| `visible_rows` | `usize` | `6` | 游戏列表同屏可见行数 |
| `font_scale` | `f32` | `1.0` | 全局字号缩放倍数，运行时自动钳制在 `0.80..=1.60`（用户可在设置页覆盖） |
| `show_status_bar` | `bool` | `true` | 是否显示顶部状态栏（时间、电量、网络） |
| `show_category_bar` | `bool` | `true` | 是否显示平台分类切换栏 |
| `show_key_hints` | `bool` | `true` | 是否显示底部按键操作提示 |
| `show_media_stage` | `bool` | `true` | 是否显示右侧封面/剪影展示舞台 |
| `anim_speed` | `enum` | `"full"` | 过渡与启动动效速度：`"full"` / `"fast"` / `"off"` |

### 2.6 可选媒体资源（相对主题/Mod 根目录）

| 字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `font_file` | `string`（可选） | 无 | 自定义字体文件（`.ttf` / `.otf` / `.ttc`） |
| `background_image` | `string`（可选） | 无 | 自定义主题壁纸（`.png` / `.jpg` / `.jpeg`） |
| `bgm_file` | `string`（可选） | 无 | 主题背景音乐文件路径 |
| `ui_sfx` | `bool` | `true` | 是否开启界面导航音效 |
| `sfx_dir` | `string`（可选） | `"sfx"`（自动探测） | 主题音效覆写目录（支持 `.wav`/`.ogg`/`.mp3`，覆盖 `tick`/`confirm`/`back`/`toggle`/`cart_insert`/`arcade_coin`/`disc_spin`） |

### 2.7 二期全要素覆写：图标 / 按键 / 音效 / 九宫格边框

- **图标覆写（`assets/icons/`）**：放置同名 `.png`/`.jpg` 自动替换对应内置矢量图标（零配置生效，缺省平滑回退）：
  - 状态栏：`wifi_connected` / `wifi`、`wifi_disconnected` / `wifi_off`、`battery_charging`、`battery_low`、`battery_full`、`battery_mid`、`battery`
  - 设置分类：`cat_display`、`cat_main_ui`、`cat_game`、`cat_controls`、`cat_network`、`cat_system`
  - 平台图标：`platform_<id>` 或 `<id>`（优先于 `/mnt/sdcard/PlatformIcons/<id>.png`）
- **按键提示覆写（`assets/keys/`）**：放置 `a.png`、`b.png`、`x.png`、`y.png`、`select.png`（或 `sel.png`）、`start.png`（或 `st.png`）、`back.png`（或 `menu.png`）、`home.png`、`l1.png`、`r1.png`、`l2.png`、`r2.png` 替换底部按键胶囊。
- **主题音效覆写（`sfx/`）**：在主题根目录创建 `sfx/`（或通过 `sfx_dir` 指定相对目录），放入 `tick.wav` / `confirm.wav` / `back.wav` / `toggle.wav` / `cart_insert.wav` / `arcade_coin.wav` / `disc_spin.wav`（亦支持 `.ogg`/`.mp3`，单文件 ≤ 4 MiB、≤ 4 秒），优先级：`主题 sfx/` ＞ `/mnt/sdcard/Sounds/` ＞ 内置合成预设。
- **九宫格（9-slice）边框贴图**：支持在 `layout.toml` 的 `rect` 元素设置 `nine_slice = { src = "assets/frames/card.png", slice = [12, 12, 12, 12], alpha = 1.0, fill_center = true }`，或在 `scheme.toml` 的 `[dialog].frame`、`[osd].frame`、`[overlay].toast_frame` 以及 `[frames]`（`panel` / `osd` / `toast` / `selection` / `card`）中配置（`slice` 支持单值 `12`、双值 `[水平, 垂直]` 或四值 `[左, 上, 右, 下]`）。

---

## 3. `mod.toml` Mod 清单字段速查

### 3.1 顶层字段

| 字段 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | `string` | 是 | — | Mod 唯一 ID（建议使用小写短横线，如 `"cyber-neon-pack"`） |
| `name` | `string` | 是 | — | Mod 显示名称 |
| `version` | `string` | 是 | — | 版本号字符串（如 `"1.0.0"`） |
| `enabled` | `bool` | 否 | `true` | 是否启用；设为 `false` 时其主题与核心均不会被加载 |
| `scheme_file` | `string` | 否 | 无 | 相对 Mod 根目录的主题配置文件路径（如 `"scheme.toml"`） |
| `entry_lua` | `string` | 否 | 无 | 相对 Mod 根目录的 Lua 脚本入口（预留扩展钩子） |
| `[[cores]]` | `array<table`> | 否 | `[]` | 声明此 Mod 提供的自定义 libretro 核心或独立模拟器启动器 |

### 3.2 `[[cores]]` 核心与独立模拟器条目字段

只要某条 `[[cores]]` 的 `platforms` 包含某平台 ID，该平台下的**任意游戏**均可在前端「单游戏核心选择器」或平台默认核心设置中直接选用。

| 字段 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | `string` | 是 | — | 核心唯一 ID（存入 `user.toml` 的 `platform_cores` / `game_cores`） |
| `name` | `string` | 是 | — | 前端核心选择器中显示的名称 |
| `platforms` | `array<string>` | 否 | `[]` | 支持的平台 ID 列表（如 `["gba"]`、`["psv", "psp"]`） |
| `core_so` | `string` | 是 | — | 核心 `.so` 或独立模拟器二进制/启动脚本路径（支持相对 Mod 根目录或绝对路径；字段别名：`binary`、`launcher`） |
| `runner` | `enum` | 否 | `"direct"` | 启动后端类型（见下表） |
| `priority` | `i32` | 否 | `0` | 排序权重，数值越大越靠前 |
| `args` | `array<string>` | 否 | `[]` | `standalone` / `emmc_bridge` 启动参数模板，支持占位符：`{mod_dir}`、`{rom}`、`{chroot_rom}`、`{core}` |
| `[cores.env]` | `table` | 否 | `{}` | 启动环境变量键值对，值支持 `{mod_dir}` 展开 |
| `wayland` | `bool` | 否 | `false` | `standalone` / `emmc_bridge` 启动前是否需要拉起 Weston Wayland 沙箱 |

`runner` 可选值：
- `"direct"`：**直启核心** — 由内置 `flux-libretro` 进程内直接加载 `aarch64` `.so` 核心（支持 0ms `HOME` 挂起、GLES2 滤镜/校色、快进/倒带）。
- `"retroarch"`：**RetroArch** — 通过外置 RetroArch 加载指定的 `.so` 核心。
- `"standalone"`：**独立模拟器** — 直接在宿主机环境运行自定义二进制或 `.sh` 启动脚本（如高阶模拟器）。
- `"emmc_bridge"`：**eMMC 桥接** — 经由 BaseOS `emmc-bridge` 在 eMMC chroot 环境中运行。

---

## 4. 完整示例模板

### 示例 A：轻量独立主题包（`themes/mint-pocket/scheme.toml`）

```toml
id = "mint-pocket"
name = "Mint Pocket"
author = "Community"
variant = "light"

bg_color = "#F1F7F4"
bg_bottom = "#E3EFE9"
panel_color = "#FFFFFF"
surface_color = "#E8F3ED"
card_color = "#FFFFFF"
text_primary = "#122620"
text_muted = "#5A756B"
accent_color = "#10B981"
badge_bg = "#D9EFE4"
badge_text = "#0E4A36"
divider_color = "#CBE3D8"

silhouette_style = "paper_print"
list_ratio = 0.52
visible_rows = 6
font_scale = 1.0
```

### 示例 B：赛博霓虹主题 Mod（含自定义剪影色板与壁纸）

`mods/cyber-neon-pack/mod.toml`：

```toml
id = "cyber-neon-pack"
name = "Cyber Neon 主题包"
version = "1.0.0"
enabled = true
scheme_file = "scheme.toml"
```

`mods/cyber-neon-pack/scheme.toml`：

```toml
id = "cyber-neon"
name = "Cyber Neon"
author = "Community"
variant = "dark"

bg_color = "#080B14"
bg_bottom = "#04060B"
panel_color = "#101626"
surface_color = "#162036"
card_color = "#0D1322"
text_primary = "#F0F6FF"
text_muted = "#7C90B8"
accent_color = "#F472B6"
badge_bg = "#1D2842"
badge_text = "#E0EAFF"
divider_color = "#223052"

ambient_glow = 0.30
shadow_strength = 0.50
card_radius = 16
item_radius = 10

silhouette_style = "retro_neon"
silhouette_shell_color = "#090D16"
silhouette_label_color = "#111827"
silhouette_accent_color = "#F472B6"

[silhouette_palette]
gba = "#818CF8"
gbc = "#C084FC"
ps1 = "#22D3EE"
sfc = "#FB7185"
neogeo = "#FACC15"

background_image = "assets/bg.png"
bgm_file = "assets/bgm.ogg"
ui_sfx = true
```

### 示例 C：自定义 libretro 直启核心 Mod

`mods/armgba-core/mod.toml`：

```toml
id = "armgba-core"
name = "armGBA 高速核心"
version = "1.0.0"
enabled = true

[[cores]]
id = "armgba"
name = "armGBA (直启)"
platforms = ["gba"]
core_so = "cores/armgba_libretro.so"
runner = "direct"
priority = 100
```

### 示例 D：高阶独立模拟器 Mod（需要 Wayland 沙箱）

`mods/vita3k-plus/mod.toml`：

```toml
id = "vita3k-plus"
name = "Vita3K-Plus 扩展"
version = "0.2.0"
enabled = true

[[cores]]
id = "vita3k_plus"
name = "Vita3K-Plus"
platforms = ["psv", "psp"]
binary = "bin/launch_vita3k.sh"
runner = "standalone"
priority = 50
wayland = true
args = ["--config", "{mod_dir}/config.yml", "{rom}"]

[cores.env]
VITA3K_HOME = "{mod_dir}/data"
SDL_AUDIODRIVER = "alsa"
```

---

## 5. 常用内置平台 ID 速查

编写 `[silhouette_palette]` 或 `[[cores]].platforms` 时，请使用 `config/platforms.toml` 中定义的平台 `id`：

- **掌机（`handheld`）**：`gb`、`gbc`、`gba`、`nds`、`psp`、`gg`、`ngp`、`ws`、`wsc`、`lynx`、`vb`、`pokemini`、`pico8`
- **卡带主机（`cart_console`）**：`fc`、`sfc`、`md`、`pce`、`n64`、`sms`、`sg1000`、`fds`、`sega32x`、`atari2600`、`atari5200`、`atari7800`、`msx`、`dos`、`scummvm`、`supergrafx`
- **光盘主机（`disc_console`）**：`ps1`、`ss`、`dc`、`pcecd`、`segacd`、`3do`、`neogeocd`、`pcfx`
- **街机与移植（`arcade_ports`）**：`fbneo`、`mame`、`neogeo`、`cps1`、`cps2`、`cps3`、`naomi`、`ports`、`flash`

---

## 6. 常见问题排查

- **主题未出现在列表中**：检查 TOML 语法是否合法（颜色值需带双引号，如 `"#38BDF8"`）；若打包在 Mod 内，确认 `mod.toml` 中 `enabled = true` 且 `scheme_file` 相对路径正确。
- **自定义核心未出现在选择器中**：确认 `core_so`（或 `binary`/`launcher`）指向的文件确实存在于磁盘，且 `platforms` 数组包含目标平台 ID；`direct` / `retroarch` 核心须为 `aarch64` Linux（GLIBC ≤ 2.39）动态库。
- **剪影风格修改未生效**：若先前在前端设置页手动切换过全局剪影风格，系统会以 `user.toml` 中的 `silhouette_style` 覆盖主题默认值；可在设置页切回或清除该覆盖。
- **字体或壁纸未加载**：资源路径均为**相对主题/Mod 根目录**的相对路径，请勿使用前导 `/`（除非指向绝对路径）。
