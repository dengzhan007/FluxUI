#!/bin/sh
# Pocket AIS (Rockchip RK3562) Display / VOP2 / MIPI-DSI Refresh-Rate & VRR Probe
# Read-only diagnostic script (POSIX sh / BusyBox ash compatible).
# Usage:
#   sh probe_rk3562_vrr.sh [output_file]
# Example via ADB:
#   adb push tools/probe_rk3562_vrr.sh /tmp/
#   adb shell "sh /tmp/probe_rk3562_vrr.sh /tmp/rk3562_vrr_report.txt"
#   adb pull /tmp/rk3562_vrr_report.txt .

OUT_FILE="${1:-}"
if [ -n "$OUT_FILE" ]; then
    exec > "$OUT_FILE" 2>&1
fi

sep() {
    printf '\n================================================================\n'
    printf ' %s\n' "$1"
    printf '================================================================\n'
}

have() {
    command -v "$1" >/dev/null 2>&1
}

read_u32_be() {
    # Read 4-byte big-endian unsigned int from a device-tree property file
    f="$1"
    [ -r "$f" ] || return 1
    if have od; then
        hex=$(od -An -tx1 -N4 "$f" 2>/dev/null | tr -d ' \n')
        [ -n "$hex" ] && printf '%u' "0x$hex" 2>/dev/null && return 0
    fi
    if have hexdump; then
        hex=$(hexdump -n 4 -v -e '1/1 "%02x"' "$f" 2>/dev/null)
        [ -n "$hex" ] && printf '%u' "0x$hex" 2>/dev/null && return 0
    fi
    return 1
}

dump_dt_str() {
    f="$1"
    [ -r "$f" ] || return 1
    tr '\0' ' ' < "$f" 2>/dev/null
}

printf 'RK3562 / Pocket AIS Refresh-Rate & VRR Capability Probe\n'
printf 'Timestamp: %s\n' "$(date 2>/dev/null || echo unknown)"

# ------------------------------------------------------------------
sep "1. Kernel, Cmdline & Display Config"
# ------------------------------------------------------------------
uname -a 2>/dev/null
[ -r /proc/version ] && cat /proc/version
printf '\n[cmdline]\n'
[ -r /proc/cmdline ] && cat /proc/cmdline

printf '\n[kernel config (DRM / VOP / DSI / Panel / Modules)]\n'
if [ -r /proc/config.gz ] && have zcat; then
    zcat /proc/config.gz | grep -E 'CONFIG_(DRM_ROCKCHIP|ROCKCHIP_VOP|ROCKCHIP_DW_MIPI_DSI|DRM_PANEL|DEBUG_FS|MODULES|DRM_DISPLAY_DP|DRM_FBDEV)' | sort
elif [ -r /boot/config-"$(uname -r)" ]; then
    grep -E 'CONFIG_(DRM_ROCKCHIP|ROCKCHIP_VOP|ROCKCHIP_DW_MIPI_DSI|DRM_PANEL|DEBUG_FS|MODULES|DRM_DISPLAY_DP|DRM_FBDEV)' /boot/config-"$(uname -r)" | sort
else
    printf 'No /proc/config.gz available\n'
fi

printf '\n[loaded display/gpu modules]\n'
if [ -r /proc/modules ]; then
    grep -iE 'drm|rockchip|vop|dsi|panel|mali|bifrost|panfrost|fb' /proc/modules || printf '(none matched — likely built-in)\n'
fi

# ------------------------------------------------------------------
sep "2. DRM Sysfs Connectors & Modes (/sys/class/drm)"
# ------------------------------------------------------------------
for c in /sys/class/drm/card*-*; do
    [ -d "$c" ] || continue
    printf '\n--- %s ---\n' "$c"
    for attr in status enabled dpms modes; do
        if [ -r "$c/$attr" ]; then
            printf '%s:\n' "$attr"
            sed 's/^/  /' "$c/$attr" 2>/dev/null
        fi
    done
done

printf '\n[fb0 sysfs]\n'
if [ -d /sys/class/graphics/fb0 ]; then
    for attr in name mode modes virtual_size stride bits_per_pixel; do
        if [ -r "/sys/class/graphics/fb0/$attr" ]; then
            printf 'fb0/%s: %s\n' "$attr" "$(tr '\n' ' ' < "/sys/class/graphics/fb0/$attr")"
        fi
    done
fi

printf '\n[custom panel sysfs check]\n'
if [ -d /sys/kernel/baseos_panel ]; then
    printf 'FOUND /sys/kernel/baseos_panel:\n'
    ls -la /sys/kernel/baseos_panel
else
    printf '/sys/kernel/baseos_panel: not present (expected on RK3562)\n'
fi

# ------------------------------------------------------------------
sep "3. DebugFS DRI Summary & Atomic State"
# ------------------------------------------------------------------
DEBUGFS_MOUNTED=0
if [ -d /sys/kernel/debug/dri ]; then
    DEBUGFS_MOUNTED=1
    printf 'debugfs dri entries:\n'
    ls -la /sys/kernel/debug/dri 2>/dev/null
    for d in /sys/kernel/debug/dri/[0-9]*; do
        [ -d "$d" ] || continue
        if [ -r "$d/summary" ]; then
            printf '\n--- %s/summary ---\n' "$d"
            cat "$d/summary" 2>/dev/null
        fi
        if [ -r "$d/state" ]; then
            printf '\n--- %s/state (CRTC & Connector excerpt) ---\n' "$d"
            grep -E '^(crtc|connector|plane)|enable=|active=|mode=|vrr|out_fence|color_mgmt|bus_format' "$d/state" 2>/dev/null | head -n 120
        fi
    done
else
    printf '/sys/kernel/debug/dri not accessible (debugfs not mounted or insufficient permissions)\n'
    mount 2>/dev/null | grep debugfs || true
fi

# ------------------------------------------------------------------
sep "4. modetest Connectors, Modes & VRR Properties"
# ------------------------------------------------------------------
if have modetest; then
    printf '[modetest -M rockchip -c]\n'
    modetest -M rockchip -c 2>&1 | head -n 160
    printf '\n[modetest -M rockchip -p (CRTCs / VRR properties)]\n'
    modetest -M rockchip -p 2>&1 | grep -iE 'CRTC|id|vrr|refresh|mode|active|gamma|ctm' | head -n 100
else
    printf 'modetest not found in PATH\n'
fi

# ------------------------------------------------------------------
sep "5. Rockchip Clock Tree (VOP / DCLK / DSI / PLLs)"
# ------------------------------------------------------------------
if [ -r /sys/kernel/debug/clk/clk_summary ]; then
    printf '[clk_summary filtered for pll / vop / dclk / dsi / lcd]\n'
    head -n 3 /sys/kernel/debug/clk/clk_summary
    grep -iE 'pll|vop|dclk|dsi|lcd|mipi' /sys/kernel/debug/clk/clk_summary | head -n 120
else
    printf '/sys/kernel/debug/clk/clk_summary not readable\n'
fi

# ------------------------------------------------------------------
sep "6. Device Tree: VOP2, MIPI-DSI & Panel Timings"
# ------------------------------------------------------------------
DT_ROOT="/proc/device-tree"
if [ -d "$DT_ROOT" ]; then
    printf '[display/vop/dsi/panel DT nodes]\n'
    find "$DT_ROOT" -maxdepth 4 \( -iname '*dsi*' -o -iname '*vop*' -o -iname '*panel*' -o -iname '*display*' \) 2>/dev/null | sort

    printf '\n[compatible strings & status]\n'
    for node in $(find "$DT_ROOT" -maxdepth 5 \( -iname '*dsi*' -o -iname '*vop*' -o -iname '*panel*' \) -type d 2>/dev/null | sort); do
        if [ -r "$node/compatible" ] || [ -r "$node/status" ]; then
            st="$(dump_dt_str "$node/status" 2>/dev/null)"
            cp="$(dump_dt_str "$node/compatible" 2>/dev/null)"
            printf '  %s | status=%s | compatible=%s\n' "$node" "${st:-<unset>}" "${cp:-<none>}"
        fi
    done

    printf '\n[panel-timing / display-timings decoded]\n'
    for tdir in $(find "$DT_ROOT" -type d \( -name 'timing*' -o -name 'panel-timing' -o -name 'display-timings' \) 2>/dev/null | sort); do
        if [ -r "$tdir/clock-frequency" ] || [ -r "$tdir/hactive" ]; then
            printf '\n  Node: %s\n' "$tdir"
            for prop in clock-frequency hactive hfront-porch hback-porch hsync-len vactive vfront-porch vback-porch vsync-len hsync-active vsync-active de-active pixelclk-active; do
                if [ -r "$tdir/$prop" ]; then
                    val="$(read_u32_be "$tdir/$prop" 2>/dev/null)"
                    printf '    %-18s = %s\n' "$prop" "${val:-<unparsed>}"
                fi
            done
            clk="$(read_u32_be "$tdir/clock-frequency" 2>/dev/null)"
            ha="$(read_u32_be "$tdir/hactive" 2>/dev/null)"
            hfp="$(read_u32_be "$tdir/hfront-porch" 2>/dev/null)"
            hbp="$(read_u32_be "$tdir/hback-porch" 2>/dev/null)"
            hs="$(read_u32_be "$tdir/hsync-len" 2>/dev/null)"
            va="$(read_u32_be "$tdir/vactive" 2>/dev/null)"
            vfp="$(read_u32_be "$tdir/vfront-porch" 2>/dev/null)"
            vbp="$(read_u32_be "$tdir/vback-porch" 2>/dev/null)"
            vs="$(read_u32_be "$tdir/vsync-len" 2>/dev/null)"
            if [ -n "$clk" ] && [ -n "$ha" ] && [ -n "$va" ] && [ -n "$hfp" ] && [ -n "$hbp" ] && [ -n "$hs" ] && [ -n "$vfp" ] && [ -n "$vbp" ] && [ -n "$vs" ]; then
                htot=$((ha + hfp + hbp + hs))
                vtot=$((va + vfp + vbp + vs))
                if [ "$htot" -gt 0 ] && [ "$vtot" -gt 0 ] && have awk; then
                    hz=$(awk -v c="$clk" -v h="$htot" -v v="$vtot" 'BEGIN { printf "%.4f", c / (h * v) }')
                    printf '    => htotal=%d, vtotal=%d, nominal_hz=%s Hz\n' "$htot" "$vtot" "$hz"
                else
                    printf '    => htotal=%d, vtotal=%d\n' "$htot" "$vtot"
                fi
            fi
        fi
    done

    printf '\n[MIPI-DSI panel flags / lanes / format]\n'
    for pdir in $(find "$DT_ROOT" -type d -iname '*panel*' 2>/dev/null | sort); do
        for prop in dsi,flags dsi,lanes dsi,format rockchip,lane-rate; do
            if [ -r "$pdir/$prop" ]; then
                val="$(read_u32_be "$pdir/$prop" 2>/dev/null)"
                printf '  %s/%s = %s\n' "$pdir" "$prop" "${val:-<raw>}"
            fi
        done
    done
else
    printf '/proc/device-tree not present\n'
fi

# ------------------------------------------------------------------
sep "7. Live Hardware VBlank IRQ Rate Measurement (2s sample)"
# ------------------------------------------------------------------
if [ -r /proc/interrupts ]; then
    vop_line_1="$(grep -iE 'vop|dsi|drm' /proc/interrupts | head -n 5)"
    printf '[t=0s]\n%s\n' "${vop_line_1:-<no vop/dsi irq line found>}"
    sleep 2
    vop_line_2="$(grep -iE 'vop|dsi|drm' /proc/interrupts | head -n 5)"
    printf '[t=2s]\n%s\n' "${vop_line_2:-<no vop/dsi irq line found>}"

    if have awk && [ -n "$vop_line_1" ] && [ -n "$vop_line_2" ]; then
        printf '\n[estimated IRQ rate over 2s]\n'
        c1=$(printf '%s\n' "$vop_line_1" | grep -i 'vop' | head -n 1 | awk '{s=0; for(i=2;i<=NF;i++) if($i ~ /^[0-9]+$/) s+=$i; else break; print s}')
        c2=$(printf '%s\n' "$vop_line_2" | grep -i 'vop' | head -n 1 | awk '{s=0; for(i=2;i<=NF;i++) if($i ~ /^[0-9]+$/) s+=$i; else break; print s}')
        if [ -n "$c1" ] && [ -n "$c2" ]; then
            diff=$((c2 - c1))
            hz=$(awk -v d="$diff" 'BEGIN { printf "%.2f", d / 2.0 }')
            printf '  VOP IRQ delta=%d in 2s => ~%s Hz\n' "$diff" "$hz"
        fi
    fi
fi

# ------------------------------------------------------------------
sep "8. Available Userspace Tools on Device"
# ------------------------------------------------------------------
for bin in modetest kmstest fbset dtc python3 insmod modprobe dmesg awk sed od hexdump; do
    if have "$bin"; then
        printf '  [OK]      %s -> %s\n' "$bin" "$(command -v "$bin")"
    else
        printf '  [missing] %s\n' "$bin"
    fi
done

printf '\n[dmesg DRM / VOP / DSI / panel init log]\n'
if have dmesg; then
    dmesg 2>/dev/null | grep -iE 'drm|vop|dsi|panel|mipi|backlight' | tail -n 60
fi

# ------------------------------------------------------------------
sep "9. Quick Feasibility Summary"
# ------------------------------------------------------------------
printf '  debugfs_dri_accessible : %s\n' "$DEBUGFS_MOUNTED"
if have modetest; then
    vrr_hit="$(modetest -M rockchip -c -p 2>/dev/null | grep -i 'vrr' | head -n 5)"
    printf '  modetest_vrr_props     : %s\n' "${vrr_hit:-none}"
else
    printf '  modetest_vrr_props     : (modetest missing — check section 3 debugfs state)\n'
fi
printf '\nInterpretation Guide:\n'
printf '  1) Check Section 5 (clk_summary): Is dclk_vop0 parented to a dedicated PLL (e.g. vpll/hpll) or shared (gpll/cpll)?\n'
printf '     - Dedicated fractional PLL => dynamic pixel-clock Hz (59.73Hz GBA / 50Hz PAL) is much more feasible.\n'
printf '     - Shared PLL => prefer VFP (vertical front porch) stretching if MIPI-DSI video mode supports it.\n'
printf '  2) Check Section 6 (panel-timing + dsi,flags): Note nominal_hz, vfront-porch, and whether panel is Video Mode.\n'
printf '  3) Check Section 2/3/4: If only 1 fixed mode is exposed and vrr_capable=0, custom Hz requires either\n'
printf '     atomic DRM custom mode testing or a Rockchip DSI/panel kernel driver patch.\n'
