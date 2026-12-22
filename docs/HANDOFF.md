# FluxUI Handoff — WebUI 摇杆灯开机白灯切色时间微调 & 一键预览

- **Active Owner**: `Gemini-Web`
- **Repository**: `dengzhan007/FluxUI`（联动 `dengzhan007/BaseOS-MultiFrontend-PocketAIS` 同名分支 `feat/led-boot-cycle-tuning`）
- **Branch**: `feat/led-boot-cycle-tuning`
- **Review / Merge Owner**: `Gemini-Web`（PR 仅在用户明确批准后合并）
- **安全红线**：全程**严禁**写入内部 eMMC `/dev/mmcblk0` 或 TF 卡 U-Boot（LBA `64..32767`）；所有 `aarch64` 编译由 GitHub Actions CI 完成，不得本地交叉编译或自行合并 PR。

---

## 1. 本次功能设计（已完成本地 `cargo test` 34/34 验证）

1. **`crates/flux-led/src/lib.rs`（已直接推送至本分支）**：
   - 新增 `/data/led.conf`（支持 `FLUXUI_LED_CONF` 环境变量覆写便于单测）的 `BOOT_CYCLE_MS` 读写：`read_boot_cycle_ms()` / `write_boot_cycle_ms()`（默认 `4250`，安全钳位 `3800..4800`，原子写入且完整保留 `MODE=` / `BRI=`）。
   - 新增 `LedClient::set_boot_cycle_ms(ms)`（发送 `boot_cycle <ms>`）与 `LedClient::test_boot(Option<u32>)`（发送 `test_boot [ms]`）。
   - 4 项 `flux-led` 单元测试已全部通过。
2. **`crates/flux-web/src/lib.rs` & `crates/flux-web/src/assets/index.html`（请 Antigravity 应用下方已验证补丁并推送）**：
   - `GET /api/system/hardware` 返回 `led_boot_cycle_ms`、`led_boot_cycle_default_ms`（`4250`）、`led_boot_cycle_min_ms`（`3800`）、`led_boot_cycle_max_ms`（`4800`）。
   - `POST /api/system/hardware` 接收可选 `led_boot_cycle_ms`，原子写入 `/data/led.conf` 并通过 `/run/baseos-led.sock` 热更新 `baseos-ledd`。
   - 新增 `POST /api/system/led/test-boot`（可选 `{ "boot_cycle_ms": 4250 }`），触发一次实时开机白灯单次呼吸→谷底切入当前主题色预览，免重启即可调准个体 MCU 频偏。
   - WebUI「壁纸与灯效 → 摇杆灯硬件参数」新增「开机白灯切色时间」滑块（`3800–4800 ms`，步进 `25 ms`）、「预览开机切色」按钮与「恢复默认 (4250ms)」按钮。

---

## 2. Antigravity 待执行步骤

### Step A：应用 `flux-web` 补丁并推送触发 CI
在 `FluxUI` 仓库检出 `feat/led-boot-cycle-tuning`，将下方补丁保存后执行 `git apply`，跑一遍 `cargo test -p flux-led -p flux-web`（34/34 绿），提交并推送至 `feat/led-boot-cycle-tuning`：

```diff
diff --git a/crates/flux-web/src/assets/index.html b/crates/flux-web/src/assets/index.html
index ff9098b..84f3e89 100644
--- a/crates/flux-web/src/assets/index.html
+++ b/crates/flux-web/src/assets/index.html
@@ -301,6 +301,10 @@ code{font-family:var(--font-mono);font-size:0.9em;background:var(--surface);padd
 <div><label>摇杆灯效</label><select id="hw-led-effect"><option value="solid">常亮</option><option value="breath">硬件呼吸</option><option value="rainbow">彩虹流光</option><option value="rainbow_breath">彩虹呼吸</option></select></div>
 <div style="display:flex;align-items:flex-end"><button class="btn-primary" onclick="saveHardware()">应用灯效硬件设置</button></div>
 </div>
+<div class="form-grid" style="margin-top:14px;padding-top:12px;border-top:1px solid var(--hairline)">
+<div style="grid-column:span 2"><label>开机白灯切色时间: <strong id="hw-led-boot-ms-val">4250 ms</strong></label><input type="range" id="hw-led-boot-ms" min="3800" max="4800" step="25" value="4250" oninput="document.getElementById('hw-led-boot-ms-val').textContent=this.value+' ms'"><div style="font-size:12px;color:var(--text-muted);margin-top:4px">微调开机单次白灯呼吸在最暗谷底切入主题色的时机（3800–4800 ms，默认 4250 ms，用于抵消不同机身 MCU 晶振频偏）。</div></div>
+<div style="display:flex;gap:8px;align-items:flex-end;flex-wrap:wrap"><button onclick="previewLedBootCycle()">预览开机切色</button><button onclick="resetLedBootCycle()">恢复默认 (4250ms)</button></div>
+</div>
 </div>
 </div>
 <div class="card"><h2>TF 卡壁纸库 <span class="badge overlay" id="wp-count">0</span></h2><div class="grid" id="wp-grid"></div></div>
@@ -620,10 +624,12 @@ function renderDisplayColor(dc){if(!dc)return;const bri=dc.brightness??0,con=dc.
 async function saveDisplayColor(){const dc=await api('/api/system/display',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({brightness:Number(document.getElementById('dc-bri').value),contrast:Number(document.getElementById('dc-con').value),saturation:Number(document.getElementById('dc-sat').value),hue:Number(document.getElementById('dc-hue').value),color_temp:Number(document.getElementById('dc-temp').value),blue_light:document.getElementById('dc-bluelight').value,handheld_color:document.getElementById('dc-handheld').value,gb_palette:document.getElementById('dc-gbpal').value})});renderDisplayColor(dc);toast('屏幕色彩校准已热更新');}
 async function applyDisplayPreset(preset){const dc=await api('/api/system/display',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({preset})});renderDisplayColor(dc);toast('已应用色彩预设');}
 async function resetDisplayColor(){const dc=await api('/api/system/display/reset',{method:'POST'});renderDisplayColor(dc);toast('已恢复默认屏幕色彩设置');}
-function renderHardware(hw){if(!hw)return;gHardware=hw;const bri=hw.brightness_pct??80;document.getElementById('hw-bri').value=bri;document.getElementById('hw-bri-val').textContent=bri+'%';document.getElementById('ov-bri').value=bri;document.getElementById('ov-bri-val').textContent=bri+'%';document.getElementById('hw-sleep').value=String(hw.sleep_timeout_secs??180);document.getElementById('hw-led-on').value=hw.led_enabled===false?'false':'true';document.getElementById('hw-led-bri').value=String(hw.led_brightness??3);document.getElementById('hw-led-effect').value=hw.led_effect||'solid';document.getElementById('hw-dpad').value=hw.dpad_debounce||'off';const perf=hw.perf_profile||'balanced';document.getElementById('hw-perf').value=perf;document.querySelectorAll('#ov-perf-btns button').forEach(b=>b.classList.toggle('btn-primary',b.dataset.perf===perf));document.getElementById('hw-ff').value=String(hw.fast_forward_speed??4);document.getElementById('hw-rewind-mode').value=hw.rewind_mode||'auto';const rmb=hw.rewind_buffer_mb??48;document.getElementById('hw-rewind-mb').value=rmb;document.getElementById('hw-rewind-mb-val').textContent=rmb+' MB';document.getElementById('hw-bgm').value=hw.bgm_enabled?'true':'false';const bvol=hw.bgm_volume??55;document.getElementById('hw-bgm-vol').value=bvol;document.getElementById('hw-bgm-vol-val').textContent=bvol+'%';document.getElementById('hw-fast-resume').value=hw.fast_resume===false?'false':'true';document.getElementById('hw-auto-load').value=hw.auto_load_state===false?'false':'true';document.getElementById('hw-auto-save').value=hw.auto_save_state===false?'false':'true';const cpuTxt=`${hw.cpu_governor||'unknown'}${hw.cpu_freq_mhz?` · ${hw.cpu_freq_mhz} MHz`:''}`;document.getElementById('hw-cpu-badge').textContent=cpuTxt;document.getElementById('ov-cpu-badge').textContent=cpuTxt;}
+function renderHardware(hw){if(!hw)return;gHardware=hw;const bri=hw.brightness_pct??80;document.getElementById('hw-bri').value=bri;document.getElementById('hw-bri-val').textContent=bri+'%';document.getElementById('ov-bri').value=bri;document.getElementById('ov-bri-val').textContent=bri+'%';document.getElementById('hw-sleep').value=String(hw.sleep_timeout_secs??180);document.getElementById('hw-led-on').value=hw.led_enabled===false?'false':'true';document.getElementById('hw-led-bri').value=String(hw.led_brightness??3);document.getElementById('hw-led-effect').value=hw.led_effect||'solid';const lbm=hw.led_boot_cycle_ms??4250;document.getElementById('hw-led-boot-ms').value=String(lbm);document.getElementById('hw-led-boot-ms-val').textContent=lbm+' ms';document.getElementById('hw-dpad').value=hw.dpad_debounce||'off';const perf=hw.perf_profile||'balanced';document.getElementById('hw-perf').value=perf;document.querySelectorAll('#ov-perf-btns button').forEach(b=>b.classList.toggle('btn-primary',b.dataset.perf===perf));document.getElementById('hw-ff').value=String(hw.fast_forward_speed??4);document.getElementById('hw-rewind-mode').value=hw.rewind_mode||'auto';const rmb=hw.rewind_buffer_mb??48;document.getElementById('hw-rewind-mb').value=rmb;document.getElementById('hw-rewind-mb-val').textContent=rmb+' MB';document.getElementById('hw-bgm').value=hw.bgm_enabled?'true':'false';const bvol=hw.bgm_volume??55;document.getElementById('hw-bgm-vol').value=bvol;document.getElementById('hw-bgm-vol-val').textContent=bvol+'%';document.getElementById('hw-fast-resume').value=hw.fast_resume===false?'false':'true';document.getElementById('hw-auto-load').value=hw.auto_load_state===false?'false':'true';document.getElementById('hw-auto-save').value=hw.auto_save_state===false?'false':'true';const cpuTxt=`${hw.cpu_governor||'unknown'}${hw.cpu_freq_mhz?` · ${hw.cpu_freq_mhz} MHz`:''}`;document.getElementById('hw-cpu-badge').textContent=cpuTxt;document.getElementById('ov-cpu-badge').textContent=cpuTxt;}
 async function quickSetPerf(profile){document.getElementById('hw-perf').value=profile;await saveHardware();}
 async function quickSetBrightness(val){document.getElementById('hw-bri').value=val;document.getElementById('hw-bri-val').textContent=val+'%';await saveHardware();}
-async function saveHardware(){const body={brightness_pct:Number(document.getElementById('hw-bri').value),sleep_timeout_secs:Number(document.getElementById('hw-sleep').value),led_enabled:document.getElementById('hw-led-on').value==='true',led_brightness:Number(document.getElementById('hw-led-bri').value),led_effect:document.getElementById('hw-led-effect').value,dpad_debounce:document.getElementById('hw-dpad').value,perf_profile:document.getElementById('hw-perf').value,fast_forward_speed:Number(document.getElementById('hw-ff').value),rewind_mode:document.getElementById('hw-rewind-mode').value,rewind_buffer_mb:Number(document.getElementById('hw-rewind-mb').value),bgm_enabled:document.getElementById('hw-bgm').value==='true',bgm_volume:Number(document.getElementById('hw-bgm-vol').value),fast_resume:document.getElementById('hw-fast-resume').value==='true',auto_load_state:document.getElementById('hw-auto-load').value==='true',auto_save_state:document.getElementById('hw-auto-save').value==='true'};const hw=await api('/api/system/hardware',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});renderHardware(hw);refreshFanStatus(false);toast('硬件控制设置已热更新');}
+async function previewLedBootCycle(){const ms=Number(document.getElementById('hw-led-boot-ms').value)||4250;try{const r=await api('/api/system/led/test-boot',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({boot_cycle_ms:ms})});toast(`已触发开机白灯切色预览 (${r.boot_cycle_ms||ms} ms)`);}catch(e){toast('预览触发失败: '+e.message);}}
+async function resetLedBootCycle(){document.getElementById('hw-led-boot-ms').value='4250';document.getElementById('hw-led-boot-ms-val').textContent='4250 ms';await saveHardware();}
+async function saveHardware(){const body={brightness_pct:Number(document.getElementById('hw-bri').value),sleep_timeout_secs:Number(document.getElementById('hw-sleep').value),led_enabled:document.getElementById('hw-led-on').value==='true',led_brightness:Number(document.getElementById('hw-led-bri').value),led_effect:document.getElementById('hw-led-effect').value,led_boot_cycle_ms:Number(document.getElementById('hw-led-boot-ms').value),dpad_debounce:document.getElementById('hw-dpad').value,perf_profile:document.getElementById('hw-perf').value,fast_forward_speed:Number(document.getElementById('hw-ff').value),rewind_mode:document.getElementById('hw-rewind-mode').value,rewind_buffer_mb:Number(document.getElementById('hw-rewind-mb').value),bgm_enabled:document.getElementById('hw-bgm').value==='true',bgm_volume:Number(document.getElementById('hw-bgm-vol').value),fast_resume:document.getElementById('hw-fast-resume').value==='true',auto_load_state:document.getElementById('hw-auto-load').value==='true',auto_save_state:document.getElementById('hw-auto-save').value==='true'};const hw=await api('/api/system/hardware',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});renderHardware(hw);refreshFanStatus(false);toast('硬件控制设置已热更新');}
 const FAN_PRESET_HINTS={auto:'自动温控（默认均衡曲线）：45°C→0% · 55°C→35% · 65°C→65% · 75°C→100%',follow_perf:'跟随性能模式：根据当前 RK3562 性能档位自动套用下方映射的风扇模式',quiet:'静音曲线：50°C→0% · 60°C→25% · 70°C→55% · 80°C→100%',balanced:'均衡曲线：45°C→0% · 55°C→35% · 65°C→65% · 75°C→100%',performance:'强冷曲线：40°C→25% · 50°C→55% · 60°C→80% · 70°C→100%',turbo:'疾风曲线：35°C→45% · 45°C→70% · 55°C→90% · 65°C→100%',off:'关闭风扇：强制输出 PWM 0%，由内核自动切断 fan-vcc 供电',custom_fixed:'临时固定转速：恒定维持下方 PWM 占空比（1–15% 死区自动抬升至 16%）',custom_curve:''};
 const FAN_BUILTIN_LABELS={auto:'自动温控',follow_perf:'跟随性能模式',quiet:'静音模式',balanced:'均衡模式',performance:'强冷模式',turbo:'疾风模式',off:'关闭风扇',custom_fixed:'临时固定转速',custom_curve:'临时温控曲线'};
 const PERF_LABELS={power_save:'省电',balanced:'均衡',performance:'性能',max:'满血'};
diff --git a/crates/flux-web/src/lib.rs b/crates/flux-web/src/lib.rs
index eb64dd5..5974b63 100644
--- a/crates/flux-web/src/lib.rs
+++ b/crates/flux-web/src/lib.rs
@@ -495,6 +495,7 @@ struct HardwarePrefsPatch {
     led_enabled: Option<bool>,
     led_brightness: Option<u8>,
     led_effect: Option<flux_mod::LedEffect>,
+    led_boot_cycle_ms: Option<u32>,
     dpad_debounce: Option<DpadDebounceTier>,
     perf_profile: Option<PerfProfile>,
     fast_forward_speed: Option<u8>,
@@ -590,6 +591,10 @@ fn hardware_json(prefs: &UserPrefs) -> serde_json::Value {
         "led_enabled": prefs.led_enabled,
         "led_brightness": prefs.effective_led_brightness(),
         "led_effect": prefs.led_effect.as_str(),
+        "led_boot_cycle_ms": flux_led::read_boot_cycle_ms(&flux_led::led_conf_path()),
+        "led_boot_cycle_default_ms": flux_led::DEFAULT_BOOT_CYCLE_MS,
+        "led_boot_cycle_min_ms": flux_led::MIN_BOOT_CYCLE_MS,
+        "led_boot_cycle_max_ms": flux_led::MAX_BOOT_CYCLE_MS,
         "dpad_debounce": prefs.dpad_debounce,
         "perf_profile": prefs.perf_profile,
         "fast_forward_speed": prefs.effective_fast_forward_speed(),
@@ -1550,6 +1555,14 @@ fn handle_request(
                     if let Some(le) = patch.led_effect {
                         prefs.led_effect = le;
                     }
+                    if let Some(boot_ms) = patch.led_boot_cycle_ms {
+                        let clamped = flux_led::clamp_boot_cycle_ms(boot_ms);
+                        let conf_path = flux_led::led_conf_path();
+                        if conf_path.parent().is_some_and(|p| p.exists()) {
+                            let _ = flux_led::write_boot_cycle_ms(&conf_path, clamped);
+                        }
+                        flux_led::LedClient::from_env().set_boot_cycle_ms(clamped);
+                    }
                     if let Some(dd) = patch.dpad_debounce {
                         prefs.dpad_debounce = dd;
                     }
@@ -1602,6 +1615,33 @@ fn handle_request(
             },
             Err(e) => err_response(400, e),
         },
+        (Method::Post, "/api/system/led/test-boot") => match read_body_limited(&mut req, 4 * 1024) {
+            Ok(body) => {
+                #[derive(Deserialize, Default)]
+                struct LedTestBootReq {
+                    boot_cycle_ms: Option<u32>,
+                }
+                let parsed: Result<LedTestBootReq, _> = if body.is_empty() {
+                    Ok(LedTestBootReq::default())
+                } else {
+                    serde_json::from_slice(&body)
+                };
+                match parsed {
+                    Ok(req_body) => {
+                        let effective = req_body
+                            .boot_cycle_ms
+                            .map(flux_led::clamp_boot_cycle_ms)
+                            .unwrap_or_else(|| {
+                                flux_led::read_boot_cycle_ms(&flux_led::led_conf_path())
+                            });
+                        flux_led::LedClient::from_env().test_boot(Some(effective));
+                        json_response(200, json!({ "ok": true, "boot_cycle_ms": effective }))
+                    }
+                    Err(e) => err_response(400, &format!("invalid test-boot json: {e}")),
+                }
+            }
+            Err(e) => err_response(400, e),
+        },
         (Method::Get, "/api/system/display") => {
             let prefs = UserPrefs::load(&ctx.user_prefs_path);
             json_response(200, display_color_json(&prefs))
@@ -3916,6 +3956,19 @@ args = ["--mod", "{mod_dir}", "{rom}"]
         assert_eq!(hw_post_v["rewind_mode"], "on");
         assert_eq!(hw_post_v["rewind_buffer_mb"], 64);
         assert_eq!(hw_post_v["sleep_timeout_secs"], 300);
+        assert_eq!(hw_post_v["led_boot_cycle_default_ms"], 4250);
+
+        let (code, tb_body) = http_call(
+            port,
+            "POST",
+            "/api/system/led/test-boot",
+            &[("Content-Type", "application/json")],
+            br#"{"boot_cycle_ms":4325}"#,
+        );
+        assert_eq!(code, 200);
+        let tb_v: serde_json::Value = serde_json::from_str(&tb_body).unwrap();
+        assert_eq!(tb_v["ok"], true);
+        assert_eq!(tb_v["boot_cycle_ms"], 4325);
 
         let png_bytes = make_solid_png(34, 197, 94);
         let (code, body) = http_call(
```

### Step B：联动实机联调（需先刷入 BaseOS `feat/led-boot-cycle-tuning` 最新 `.aisupd`，再用 `tools/adb-update.ps1` 部署本分支 FluxUI CI 产物）
1. **CLI 与配置持久化**：`baseos-led boot-cycle` 默认返回 `4250`；`baseos-led status` 显示 `BOOT_CYCLE_MS=4250`；执行 `baseos-led mode cyan` 后确认 `/data/led.conf` 不丢失 `BOOT_CYCLE_MS`。
2. **WebUI 读写与保存**：访问 WebUI「外观 → 壁纸与灯效 → 摇杆灯硬件参数」，调节「开机白灯切色时间」（如 `4300 ms`）点击「应用灯效硬件设置」，确认 `/data/led.conf` 更新为 `BOOT_CYCLE_MS=4300` 且刷新网页后回显 `4300 ms`。
3. **免重启一键预览**：拖动滑块点击「预览开机切色」（`POST /api/system/led/test-boot`），实机目视确认白灯完整呼吸 1 次后在最暗谷底无缝切回当前 FluxUI 颜色/灯效；点击「恢复默认 (4250ms)」确认回写 `4250`。
4. **实机重启验证**：使用默认 `4250 ms` 或用户满意值执行 1 次完整重启，确认开机单次白灯呼吸切色顺滑无双呼吸。

---

## 3. Verification Report（Antigravity 回填区）

- **CI Run / Artifact**：
  - FluxUI PR #62：Run [`51064541701`](https://github.com/dengzhan007/FluxUI/actions/runs/51064541701) / Commit `98a374c766e5aefe9841d55fa6d9c62e7754fe80`（`Host Check & Test` 46s + `Build Pocket AIS (aarch64)` 1m52s 双绿）
  - 部署产物 `bin/fluxui` SHA-256：`214d94305a58d57d5738b7d24a635e1355714ffd96f86ed88689c5cea1e6124a`（`tools/adb-update.ps1 -RunId 51064541701 -NoReboot`）
  - 联动 BaseOS PR #29：Run [`51063917514`](https://github.com/dengzhan007/BaseOS-MultiFrontend-PocketAIS/actions/runs/51063917514) / Commit `3c3ace6c2c023d1cc5019bb595150346649f0030`（`baseos-pocket-ais-update-173`，`BASEOS_BUILD=f4cc8953eac4c090c2013f4dff51971e8e3ff021`，`.aisupd` SHA-256 `9434f920c04932f289f36e3268dd5d0a9ad6c544626c470315279bd79490a2bb`）
- **实机验收结果（`pocket-ais-baseos`）**：
  - **补丁与 CI**：按 `docs/HANDOFF.md` 应用 `crates/flux-web/src/assets/index.html` 与 `crates/flux-web/src/lib.rs` 补丁并推送触发 PR #62 CI；因本地 Windows GNU 缺 `gcc.exe` 编译 `ring`/`luajit-src`，全量 `cargo test --workspace` 与 `aarch64` 编译均由 Linux CI Run `51064541701` 验证通过。
  - **BaseOS A/B 升级与安全校验**：PASS — Slot `B` (`e37a7039`) → Slot `A` (`f4cc8953`)，33.18s 写入校验后自动切换并 commit（`trial: none (committed)`），`/mnt/sdcard/*.aisupd` 已自动清理；零触碰 `/dev/mmcblk0` 与 U-Boot。
  - **CLI 与持久化**：PASS — `baseos-led boot-cycle` 默认返回 `4250`；`baseos-led status` 输出 `BOOT_CYCLE_MS=4250`；设置 `4300` 后执行 `baseos-led mode cyan`，`/data/led.conf` 保留 `BOOT_CYCLE_MS=4300`；越界 `9999` 钳位至 `4800`；`default` 恢复 `4250`。
  - **WebUI 滑块读写与保存**：PASS — 经 `adb forward tcp:18080 tcp:8080` 验证主页 HTML 含 `hw-led-boot-ms` 滑块、`previewLedBootCycle`、`resetLedBootCycle`、「预览开机切色」与「恢复默认 (4250ms)」；`GET /api/system/hardware` 返回 `led_boot_cycle_ms=4250, default=4250, min=3800, max=4800`；`POST` `4300` 后重读及 `/data/led.conf` 均为 `4300`；`POST` `1000` 钳位至 `3800`；恢复 `4250` 后 `/data/led.conf` 回写 `BOOT_CYCLE_MS=4250`。
  - **免重启「预览开机切色」**：PASS — `POST /api/system/led/test-boot` `{"boot_cycle_ms":4300}` 返回 `200 {"ok":true,"boot_cycle_ms":4300}`；CLI `baseos-led test-boot 4250` 返回 `exit=0`，结束后 `baseos-ledd` 状态正常。（**注**：开机/预览白灯呼吸切色肉眼观感建议用户实机顺眼确认一次。）
  - **实机重启回归（2 次）**：PASS — `2c7d3945...` → `61429735...` → `9c7754bb...`，两次重启后均保持 Slot `A` committed、`MODE=white BRI=4 BOOT_CYCLE_MS=4250`、`/run/baseos-ledd-boot-done` 存在、`baseos-ledd --daemon` 与 `fluxui` 正常运行。
  - **清理状态**：已移除 `adb forward tcp:18080`，`/data/led.conf` 已还原为 `MODE=white / BRI=4 / BOOT_CYCLE_MS=4250`。
  - **备注**：第 1 次重启后数分钟读取 `baseos-led status` 曾见 `VCC_LED=0`（与升级前基线一致），第 2 次重启刚进入 FluxUI 时为 `VCC_LED=1`，守护进程与 socket 均在线。
