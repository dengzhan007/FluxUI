# FluxUI

专为 **Pocket AIS（4.5" 1024×768 4:3）** 与 [FluxOS](https://github.com/dengzhan007/FluxOS) 打造的 60 帧原生掌机游戏界面与 `:8080` 无线管理台——上手即玩、全程免拔卡、每一处交互都为掌机手感而设计。

> **快速入口**
> - 📖 **完整使用手册**：[`FluxOS/docs/USER_MANUAL.md`](https://github.com/dengzhan007/FluxOS/blob/main/docs/USER_MANUAL.md)
> - 🧩 **三仓生态**：
>   - **系统底座**：[`dengzhan007/FluxOS`](https://github.com/dengzhan007/FluxOS)
>   - **掌机界面与 Web 管理台（本仓）**：[`dengzhan007/FluxUI`](https://github.com/dengzhan007/FluxUI)
>   - **核心与扩展商店**：[`dengzhan007/FluxOS-Extensions`](https://github.com/dengzhan007/FluxOS-Extensions)

---

## 玩家核心体验

### 1. 丝滑跟手的 60 帧掌机界面
- **开箱即美的动态视觉**：专为 1024×768 4:3 屏幕精调，默认搭载流畅的 **Silk Waves** 动态壁纸，快速翻页、切平台与加载游戏封面全程稳定 60 FPS，不掉帧、不闪屏。
- **全要素自由换装**：支持切换主题、自定义强调色、上传静态壁纸（可自动提取主色联动摇杆灯）、直接放入 `.ttf/.otf/.ttc` 字体即换即用，以及分平台背景音乐（BGM）与原机 BIOS 开机动画。
- **清晰好找的游戏库**：支持平铺 / 文件夹双浏览模式、`START` 快捷筛选与排序、拼音首字母全库秒搜（如输入 `bkm` 找宝可梦）、收藏夹与游玩时长统计。

### 2. 拿起来就爽玩的模拟体验
- **开机秒续与游戏快切**：开启 **Fast-Resume** 后关机自动保存进度、下次开机直接回到刚才那一帧；在游戏列表按 **`R2`** 可呼出游戏快切器，在多款常玩游戏间秒速切换。
- **防失误的存档与辅助**：
  - 即时存档自动保留 `.undo` 回退副本，手滑误按存错档也能一键救回；
  - 内置 **时光回溯（Rewind）**、最高 `6×` 快进、金手指（`.cht`）、游戏内攻略阅读器与局域网联机（LAN Netplay）。
- **不止经典主机**：原生支持 **Ruffle Flash（`.swf`）**、**PortMaster**（含 4:3 中文排版自动适配）以及 PS1/DC/SS 多盘 `.m3u` + `.chd` 热换碟、`.zip` 自动解压。
- **原汁原味的画面调校**：内置智能整数缩放、LCD 网格、CRT 扫描线与四通道滤镜；支持整数/自适应双套遮罩自动匹配（`Bezels/integer/` + `Bezels/fit/`）与动态反射边框，还有 GB/GBC/GBA 液晶校色与 5 款经典 GB 调色板。

### 3. 免拔卡的 `:8080` 无线 Web 管理台
掌机连上 Wi-Fi 后，用电脑或手机浏览器打开 **`http://<掌机IP>:8080`**，不用拔 TF 卡就能一站式打理整台掌机：

- **多种方式轻松传游戏**：支持大镜像拖拽直传，重命名自动联动同步存档/封面/金手指；支持一键导入多平台 `.zip` 合集，以及直接复用 **天马 G（`metadata.pegasus.txt`）** 与 **ES-DE（`gamelist.xml`）** 整合包封面与中文简介。
- **可视化热键工作室（Hotkey Studio）**：直观的 Pocket AIS 掌机按键图示，支持直接在真机上手按录制组合键、微调长按/双击灵敏度、冲突一键互换，保存后游戏内免重启立刻生效。
- **扩展中心与 BIOS 体检**：对接 [`FluxOS-Extensions`](https://github.com/dengzhan007/FluxOS-Extensions) 在线一键安装 46 个 64 位核心与 SaveDeck / GBAStation 存档同步扩展（支持配置 GitHub 加速源与直链安装）；一键扫描各平台缺失 BIOS 并自动归位上传。
- **云存档与整机备份**：内置 **WebDAV** 与 **LinkSave**（支持 HTTP / WebDAV / S3）多云存档同步与冲突三方裁决；一键导出/恢复 `Config/` 与 `Saves/` 备份包，换卡或重装零烦恼。
- **全套硬件与运维面板**：可视化编辑 16 套 PWM 风扇温控曲线与分平台风扇/性能规则、屏幕实时校色与护眼蓝光调节、7 色摇杆灯校准、SMB/FTP/SSH 快捷开关、USB-C（ADB / OTG 主机）切换、在线文件管理器、TF 卡健康检测与一键 OTA 升级。

---

## 开发者构建参考

<details>
<summary>展开查看本地测试与 aarch64 交叉编译命令</summary>

```bash
# 运行主机单元测试
cargo test --workspace

# 交叉编译 Pocket AIS (aarch64) 产物（需安装 gcc-aarch64-linux-gnu 与 libc6-dev-arm64-cross）
rustup target add aarch64-unknown-linux-gnu
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
cargo build --profile device --target aarch64-unknown-linux-gnu -p flux-app
```

正式发布包由 [`FluxOS`](https://github.com/dengzhan007/FluxOS) 的 `Build Pocket AIS (RK3562)` 工作流自动拉取本仓 `main` 打包。双仓唯一待办清单维护于 [`FluxOS/docs/TODO.md`](https://github.com/dengzhan007/FluxOS/blob/main/docs/TODO.md)。

</details>
