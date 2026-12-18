# Pocket AIS 全平台识别与量化性能待测清单 (`docs/BENCHMARK_CHECKLIST.md`)

本清单用于在 **AISLPC Pocket AIS（RK3562 + Mali-G52 + 1024×768）** 上系统验收全部 21 个可运行平台的：
1. **游戏列表识别**（ROM 扩展名扫描、多盘 `.m3u`、封面加载）；
2. **正常运行与视觉效果**（优先点对点整数缩放，否则按比例全屏 + 推荐滤镜 + 静态 Bezel 遮罩）；
3. **量化性能基线**（为 M11 的 CPU OPP 甜点定频、Mali-G52 GPU `devfreq` 联动与分平台默认性能档位表提供实测数据）。

> 红线提醒：所有采集命令均为只读或仅写 `/tmp` / TF 卡，**严禁写入 `/dev/mmcblk0`**。

## 一、RK3562 CPU / GPU 真实 OPP 频点表采集（测前执行一次）

本地 Agent 请先执行以下单行命令抓取本机真实 CPU 与 GPU 可用频点表、调速器与温度节点，并填入下表：

```bash
adb shell 'echo "=== CPU ==="; cat /sys/devices/system/cpu/cpufreq/policy0/scaling_available_governors; cat /sys/devices/system/cpu/cpufreq/policy0/scaling_available_frequencies; echo "=== GPU ==="; for d in /sys/class/devfreq/*gpu*; do echo "$d"; cat "$d/available_governors" 2>/dev/null; cat "$d/available_frequencies" 2>/dev/null; cat "$d/governor" 2>/dev/null; cat "$d/cur_freq" 2>/dev/null; done; echo "=== THERMAL ==="; for z in /sys/class/thermal/thermal_zone*; do echo "$(cat $z/type 2>/dev/null): $(cat $z/temp 2>/dev/null)"; done'
```

| 硬件项 | 可用调速器 (`available_governors`) | 可用频点表 (`available_frequencies`) | 当前默认状态 |
| :--- | :--- | :--- | :--- |
| **CPU (`policy0`)** | _待填_ | _待填_ | _待填_ |
| **GPU (`Mali-G52 devfreq`)** | _待填_ | _待填_ | _待填_ |
| **SoC 温度基线 (待机)** | — | — | _待填 °C_ |

## 二、本地 Agent 量化采集命令（每测完一个平台执行）

### 1. 检查 21 平台 ROM 目录存在性与文件数（测前/放入 ROM 后执行）
```bash
adb shell 'for d in GB GBC GBA GG NGP FC SFC MD SEGACD PCE PCECD NEOGEO FBNEO MAME NDS PS N64 PSP SATURN DC Ports; do c=$(ls -1 "/mnt/sdcard/Roms/$d" 2>/dev/null | wc -l); echo "$d: $c"; done'
```

### 2. 以量化基准模式启动 FluxUI（直启核心自动每秒输出 `core / submit / eff_fps`）
```bash
adb shell 'killall -9 fluxui 2>/dev/null; sleep 1; nohup sh -c "FLUXUI_BENCH_FPS=1 /mnt/sdcard/Frontends/fluxui/launch.sh" > /tmp/fluxui_bench.log 2>&1 &'
```

### 3. 游戏运行稳定 15–30 秒后，抓取当前平台的量化快照（帧率 + CPU/GPU 频点 + 温度 + pageflip）
```bash
adb shell 'echo "=== PERF (last 10) ==="; grep -E "FluxUI direct libretro|FluxUI ingame perf" /tmp/fluxui_bench.log | tail -n 12; echo "=== CPU ==="; cat /sys/devices/system/cpu/cpufreq/policy0/scaling_governor; cat /sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq; echo "=== GPU ==="; for d in /sys/class/devfreq/*gpu*; do echo "$d $(cat $d/governor 2>/dev/null) $(cat $d/cur_freq 2>/dev/null)"; done; echo "=== TEMP ==="; cat /sys/class/thermal/thermal_zone0/temp 2>/dev/null; echo "=== PAGEFLIP ==="; dmesg | grep -ic "pageflip: -16"'
```

### 4. 达标判定标准
- **PASS（可保持 `Balanced`）**：开启目标缩放 + 推荐滤镜 + Bezel 后，`eff_fps >= 59.3`（或 PAL 49.5+）、`pageflip: -16` 增量 = `0`、音频无明显爆音。
- **NEED_PERF（需升 `Performance` 或更高甜点频）**：`Balanced` 下 `eff_fps < 59.0` 或波动超过 `2 FPS`，此时切 `Performance` 复测并记录两组数据。
- **FAIL（异常）**：列表未识别、闪退、黑屏、缺 BIOS 或按键异常，在备注中记录具体日志片段。

## 三、直启核心平台待测矩阵（15 个）

> 测试条件：全局默认 `Balanced`（掉帧则补测 `Performance`），并按表中缩放与滤镜/Bezel 组合开启。

| 状态 | 平台 (`rom_dir` / 核心) | 推荐压测游戏 | 目标缩放 / 视觉组合 | 列表识别 | `core_ms` | `submit_ms` | `eff_fps` (Balanced / Perf) | 实测 CPU / GPU MHz | 温度 / `-16` | 推荐默认性能档 & 备注 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `[ ]` | **GB** (`GB` / `gambatte`) | 塞尔达：织梦岛 | 整数 5× (`800×720`) + LCD + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **GBC** (`GBC` / `gambatte`) | 桑塔 (Shantae) | 整数 5× (`800×720`) + LCD + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **GBA** (`GBA` / `mgba`) | 黄金太阳 / 宝可梦釉色 | 整数 4× (`960×640`) + LCD + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **GG** (`GG` / `genesis_plus_gx`) | 索尼克 2 / 银河快枪手 | 整数 5× (`800×720`) + LCD + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **NGP** (`NGP` / `beetle_ngp`) | SNK vs. Capcom 千年之战 | 整数 5× (`800×760`) + LCD + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **FC** (`FC` / `fceumm`) | 星际战士 (Recca) | 整数 3× (`768×720`) + 扫描线 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **SFC** (`SFC` / `snes9x`) | 耀西岛 (Super FX2) | 整数 3× (`768×672`) + 扫描线 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **MD** (`MD` / `genesis_plus_gx`) | 火枪英雄 / 异形战士 | 整数 3× (`960×672`) + 扫描线 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **Sega CD** (`SEGACD` / `genesis_plus_gx`) | 索尼克 CD (`.chd`) | 整数 3× (`960×672`) + 扫描线 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定（需确认 BIOS）_ |
| `[ ]` | **PCE** (`PCE` / `beetle_pce_fast`) | 士兵之刃 (Soldier Blade) | 按比例全屏 + 扫描线 | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **PCE CD** (`PCECD` / `beetle_pce_fast`) | 恶魔城 血之轮回 (`.chd`) | 按比例全屏 + 扫描线 | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定（需 `syscard3.pce`）_ |
| `[ ]` | **Neo Geo** (`NEOGEO` / `fbneo`) | 合金弹头 3 / 拳皇 98 | 整数 3× (`960×672`) + 扫描线 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定（需 `neogeo.zip`）_ |
| `[ ]` | **FBNeo** (`FBNEO` / `fbneo`) | 街霸 III 3rd Strike (CPS3) | 按比例全屏 + 扫描线/锐利柔化 | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **MAME** (`MAME` / `mame2003_plus`) | 怒首领蜂 / 铁钩船长 | 按比例全屏 + 扫描线/锐利柔化 | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |
| `[ ]` | **NDS** (`NDS` / `melonds`) | 马力欧卡丁车 DS / 宝可梦黑2 | 双屏整数 2× (`512×768`) + 锐利柔化 + Bezel | _待测_ | _ms_ | _ms_ | _/_ | _/_ | _°C / 0_ | _待定_ |

## 四、外置独立模拟器桥接平台待测矩阵（`emmc_bridge`，6 个）

> 说明：这类平台不输出 `FluxUI ingame perf` 日志，请通过模拟器自带 FPS 显示 + 第 2 节快照命令采集 CPU/GPU 频点与温度，同时验证退出后 FluxUI 是否正常拉回主菜单且 CPU 回落至 `powersave 408 MHz`。

| 状态 | 平台 (`rom_dir` / 模拟器) | 推荐压测游戏 | 目标缩放 / 内部分辨率 | 列表识别 | 拉起与退出恢复 | 实测 FPS (Balanced / Perf) | 实测 CPU / GPU MHz | 温度 | 推荐默认性能档 & 备注 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `[ ]` | **PS1** (`PS` / `duckstation-sa`) | 血腥咆哮 2 / GT2 (`.chd`) | 4:3 按比例全屏 / 2× 分辨率 | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
| `[ ]` | **N64** (`N64` / `mupen64plus`) | 007 黄金眼 / 班卓熊 | 4:3 按比例全屏 / 1×–2× | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
| `[ ]` | **PSP** (`PSP` / `ppsspp`) | 战神奥林匹斯 / 怪猎 P3 | 按比例全屏 (或 2× 整数) / 1×–2× | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
| `[ ]` | **SS** (`SATURN` / `yabasanshiro`) | 铁甲飞龙 2 / VR 战士 2 (`.chd`) | 4:3 按比例全屏 / 1× | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
| `[ ]` | **DC** (`DC` / `flycast`) | 疯狂出租车 / 灵魂能力 (`.chd`) | 4:3 按比例全屏 / 1× (480p) | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
| `[ ]` | **Ports** (`Ports` / `start_portmaster.sh`) | 蔚蓝 / 星露谷物语 (`.sh`) | 原生全屏 | _待测_ | _待测_ | _/_ | _/_ | _°C_ | _待定_ |
