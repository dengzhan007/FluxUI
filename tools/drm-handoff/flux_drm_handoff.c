/*
 * FluxUI KMSDRM First-Swap Handoff Hook (LD_PRELOAD) for Pocket AIS (RK3562).
 *
 * Eliminates the single-frame black flicker on SDL2 KMSDRM's first
 * SDL_GL_SwapWindow (fb=129[fbcon] -> fb=131[fluxui]) without rebuilding
 * libSDL2 or the kernel.
 *
 * Intercepts ioctl(fd, DRM_IOCTL_MODE_SETCRTC, ...) for the fluxui process
 * ONLY on the very first active same-mode FB transition (cur.fb_id != req->fb_id):
 *   - No-op same-FB SETCRTC (cur.fb_id == req->fb_id, e.g. 129 -> 129) is
 *     short-circuited (return 0) WITHOUT consuming the one-shot handoff flag,
 *     so the real 129 -> 131 transition is intercepted.
 *   FLUX_DRM_HANDOFF_MODE=pageflip (default)
 *       Converts the first same-mode DRM_IOCTL_MODE_SETCRTC (cur_fb -> new_fb)
 *       into a VBlank-synchronized DRM_IOCTL_MODE_PAGE_FLIP (waiting for and
 *       consuming our own DRM_EVENT_FLIP_COMPLETE so SDL2's event queue stays
 *       clean). Falls back to real DRM_IOCTL_MODE_SETCRTC on any mismatch or error.
 *   FLUX_DRM_HANDOFF_MODE=skip1
 *       Skips presenting the first swap buffer (fb=131), keeping fbcon
 *       (fb=129) undisturbed on screen and returning 0 to SDL2 so frame 2
 *       (fb=132) performs the first atomic DRM_IOCTL_MODE_PAGE_FLIP directly.
 *   FLUX_DRM_HANDOFF_MODE=off
 *       Pass-through (disables interception).
 */

#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <poll.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

/* ---- Minimal Linux DRM UAPI definitions (headerless, 64-bit safe) ---- */

struct flux_drm_mode_modeinfo {
    uint32_t clock;
    uint16_t hdisplay;
    uint16_t hsync_start;
    uint16_t hsync_end;
    uint16_t htotal;
    uint16_t hskew;
    uint16_t vdisplay;
    uint16_t vsync_start;
    uint16_t vsync_end;
    uint16_t vtotal;
    uint16_t vscan;
    uint32_t vrefresh;
    uint32_t flags;
    uint32_t type;
    char name[32];
};

struct flux_drm_mode_crtc {
    uint64_t set_connectors_ptr;
    uint32_t count_connectors;
    uint32_t crtc_id;
    uint32_t fb_id;
    uint32_t x;
    uint32_t y;
    uint32_t gamma_size;
    uint32_t mode_valid;
    struct flux_drm_mode_modeinfo mode;
};

struct flux_drm_mode_crtc_page_flip {
    uint32_t crtc_id;
    uint32_t fb_id;
    uint32_t flags;
    uint32_t reserved;
    uint64_t user_data;
};

struct flux_drm_event {
    uint32_t type;
    uint32_t length;
};

struct flux_drm_event_vblank {
    struct flux_drm_event base;
    uint64_t user_data;
    uint32_t tv_sec;
    uint32_t tv_usec;
    uint32_t sequence;
    uint32_t crtc_id;
};

_Static_assert(sizeof(struct flux_drm_mode_modeinfo) == 68, "drm_mode_modeinfo size");
_Static_assert(sizeof(struct flux_drm_mode_crtc) == 104, "drm_mode_crtc size");
_Static_assert(sizeof(struct flux_drm_mode_crtc_page_flip) == 24, "drm_mode_crtc_page_flip size");
_Static_assert(sizeof(struct flux_drm_event) == 8, "drm_event size");
_Static_assert(sizeof(struct flux_drm_event_vblank) == 32, "drm_event_vblank size");

#define FLUX_DRM_IOCTL_MODE_GETCRTC    _IOWR('d', 0xA1, struct flux_drm_mode_crtc)
#define FLUX_DRM_IOCTL_MODE_SETCRTC    _IOWR('d', 0xA2, struct flux_drm_mode_crtc)
#define FLUX_DRM_IOCTL_MODE_PAGE_FLIP  _IOWR('d', 0xB0, struct flux_drm_mode_crtc_page_flip)

#define FLUX_DRM_MODE_PAGE_FLIP_EVENT  0x01u
#define FLUX_DRM_EVENT_FLIP_COMPLETE   0x02u
#define FLUX_HANDOFF_FLIP_COOKIE       0x464C555850463100ULL /* "FLUXPF1\0" */

typedef int (*PFN_ioctl)(int, unsigned long, ...);

enum handoff_mode {
    MODE_UNINIT = 0,
    MODE_OFF,
    MODE_PAGEFLIP,
    MODE_SKIP1,
};

static PFN_ioctl g_real_ioctl = NULL;
static int g_mode = MODE_UNINIT;
static int g_handoff_done = 0;
static int g_post_log_count = 0;

static double mono_sec(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0.0;
    }
    return (double)ts.tv_sec + (double)ts.tv_nsec * 1e-9;
}

static void resolve_real_ioctl(void) {
    if (!g_real_ioctl) {
        g_real_ioctl = (PFN_ioctl)dlsym(RTLD_NEXT, "ioctl");
    }
}

static int get_handoff_mode(void) {
    if (g_mode != MODE_UNINIT) {
        return g_mode;
    }
    const char *all = getenv("FLUX_DRM_HANDOFF_ALL");
    if (!all || strcmp(all, "1") != 0) {
        const char *prog = program_invocation_short_name;
        if (!prog || strcmp(prog, "fluxui") != 0) {
            g_mode = MODE_OFF;
            return g_mode;
        }
    }
    const char *env = getenv("FLUX_DRM_HANDOFF_MODE");
    if (!env || !env[0] || strcmp(env, "pageflip") == 0) {
        g_mode = MODE_PAGEFLIP;
    } else if (strcmp(env, "skip1") == 0) {
        g_mode = MODE_SKIP1;
    } else if (strcmp(env, "off") == 0 || strcmp(env, "0") == 0) {
        g_mode = MODE_OFF;
    } else {
        g_mode = MODE_PAGEFLIP;
    }
    return g_mode;
}

static int modes_match(const struct flux_drm_mode_modeinfo *a,
                       const struct flux_drm_mode_modeinfo *b) {
    return a->clock == b->clock &&
           a->hdisplay == b->hdisplay &&
           a->vdisplay == b->vdisplay &&
           a->htotal == b->htotal &&
           a->vtotal == b->vtotal;
}

static int wait_flip_complete(int fd, uint64_t cookie, int timeout_ms) {
    struct pollfd pfd;
    pfd.fd = fd;
    pfd.events = POLLIN;
    pfd.revents = 0;

    int remaining = timeout_ms;
    while (remaining > 0) {
        double t0 = mono_sec();
        int pr = poll(&pfd, 1, remaining);
        if (pr < 0) {
            if (errno == EINTR) {
                int elapsed = (int)((mono_sec() - t0) * 1000.0);
                remaining -= (elapsed > 0 ? elapsed : 1);
                continue;
            }
            return -1;
        }
        if (pr == 0) {
            return -2; /* timeout */
        }
        uint8_t buf[1024];
        ssize_t n = read(fd, buf, sizeof(buf));
        if (n < 0) {
            if (errno == EINTR || errno == EAGAIN) {
                continue;
            }
            return -1;
        }
        ssize_t off = 0;
        while (off + (ssize_t)sizeof(struct flux_drm_event) <= n) {
            struct flux_drm_event ev;
            memcpy(&ev, buf + off, sizeof(ev));
            if (ev.length < sizeof(struct flux_drm_event) ||
                off + (ssize_t)ev.length > n) {
                break;
            }
            if (ev.type == FLUX_DRM_EVENT_FLIP_COMPLETE &&
                ev.length >= sizeof(struct flux_drm_event_vblank)) {
                struct flux_drm_event_vblank vbl;
                memcpy(&vbl, buf + off, sizeof(vbl));
                if (vbl.user_data == cookie) {
                    return 0;
                }
            }
            off += (ssize_t)ev.length;
        }
        int elapsed = (int)((mono_sec() - t0) * 1000.0);
        remaining -= (elapsed > 0 ? elapsed : 1);
    }
    return -2;
}

int ioctl(int fd, unsigned long request, ...) {
    resolve_real_ioctl();
    va_list ap;
    va_start(ap, request);
    void *arg = va_arg(ap, void *);
    va_end(ap);

    if (!g_real_ioctl) {
        errno = ENOSYS;
        return -1;
    }

    if (request == FLUX_DRM_IOCTL_MODE_SETCRTC && arg != NULL) {
        int mode = get_handoff_mode();
        if (!g_handoff_done && (mode == MODE_PAGEFLIP || mode == MODE_SKIP1)) {
            const struct flux_drm_mode_crtc *req = (const struct flux_drm_mode_crtc *)arg;
            if (req->crtc_id != 0 && req->fb_id != 0 &&
                req->mode_valid != 0 && req->count_connectors > 0) {
                struct flux_drm_mode_crtc cur;
                memset(&cur, 0, sizeof(cur));
                cur.crtc_id = req->crtc_id;
                int gr = g_real_ioctl(fd, FLUX_DRM_IOCTL_MODE_GETCRTC, &cur);
                if (gr == 0 &&
                    cur.mode_valid != 0 &&
                    cur.fb_id != 0 &&
                    cur.x == req->x &&
                    cur.y == req->y &&
                    modes_match(&cur.mode, &req->mode)) {
                    double t0 = mono_sec();

                    /*
                     * SDL2 KMSDRM may emit a redundant same-FB SETCRTC
                     * (e.g. cur_fb=129 -> req_fb=129) right before switching to
                     * the first GBM BO (129 -> 131). Short-circuit the no-op
                     * without disarming g_handoff_done so 129 -> 131 is caught.
                     */
                    if (cur.fb_id == req->fb_id) {
                        fprintf(stderr,
                                "[drm-handoff] t=%.3fs noop_same_fb crtc=%u fb=%u (%ux%u) -> return 0 (armed)\n",
                                t0, (unsigned)req->crtc_id, (unsigned)req->fb_id,
                                (unsigned)req->mode.hdisplay, (unsigned)req->mode.vdisplay);
                        fflush(stderr);
                        return 0;
                    }

                    g_handoff_done = 1;

                    if (mode == MODE_SKIP1) {
                        fprintf(stderr,
                                "[drm-handoff] t=%.3fs mode=skip1 crtc=%u cur_fb=%u skipped_fb=%u (%ux%u)\n",
                                t0, (unsigned)req->crtc_id, (unsigned)cur.fb_id,
                                (unsigned)req->fb_id, (unsigned)req->mode.hdisplay,
                                (unsigned)req->mode.vdisplay);
                        fflush(stderr);
                        return 0;
                    }

                    struct flux_drm_mode_crtc_page_flip flip;
                    memset(&flip, 0, sizeof(flip));
                    flip.crtc_id = req->crtc_id;
                    flip.fb_id = req->fb_id;
                    flip.flags = FLUX_DRM_MODE_PAGE_FLIP_EVENT;
                    flip.user_data = FLUX_HANDOFF_FLIP_COOKIE;

                    int pr = g_real_ioctl(fd, FLUX_DRM_IOCTL_MODE_PAGE_FLIP, &flip);
                    if (pr == 0) {
                        int wr = wait_flip_complete(fd, FLUX_HANDOFF_FLIP_COOKIE, 250);
                        double dt_ms = (mono_sec() - t0) * 1000.0;
                        fprintf(stderr,
                                "[drm-handoff] t=%.3fs mode=pageflip crtc=%u cur_fb=%u -> new_fb=%u (%ux%u) wait=%d dt=%.1fms\n",
                                t0, (unsigned)req->crtc_id, (unsigned)cur.fb_id,
                                (unsigned)req->fb_id, (unsigned)req->mode.hdisplay,
                                (unsigned)req->mode.vdisplay, wr, dt_ms);
                        fflush(stderr);
                        return 0;
                    }
                    int saved_errno = errno;
                    fprintf(stderr,
                            "[drm-handoff] t=%.3fs mode=pageflip failed errno=%d (%s) crtc=%u cur_fb=%u -> new_fb=%u; falling back to SETCRTC\n",
                            t0, saved_errno, strerror(saved_errno),
                            (unsigned)req->crtc_id, (unsigned)cur.fb_id, (unsigned)req->fb_id);
                    fflush(stderr);
                    errno = saved_errno;
                } else {
                    if (cur.fb_id != req->fb_id) {
                        g_handoff_done = 1;
                    }
                    fprintf(stderr,
                            "[drm-handoff] t=%.3fs passthrough SETCRTC gr=%d crtc=%u cur_fb=%u->%u cur_valid=%u req_valid=%u cur=%ux%u req=%ux%u armed=%d\n",
                            mono_sec(), gr, (unsigned)req->crtc_id, (unsigned)cur.fb_id,
                            (unsigned)req->fb_id, (unsigned)cur.mode_valid,
                            (unsigned)req->mode_valid, (unsigned)cur.mode.hdisplay,
                            (unsigned)cur.mode.vdisplay, (unsigned)req->mode.hdisplay,
                            (unsigned)req->mode.vdisplay, !g_handoff_done);
                    fflush(stderr);
                }
            }
        } else if (g_handoff_done && (mode == MODE_PAGEFLIP || mode == MODE_SKIP1) && g_post_log_count < 5) {
            const struct flux_drm_mode_crtc *req = (const struct flux_drm_mode_crtc *)arg;
            g_post_log_count++;
            fprintf(stderr,
                    "[drm-handoff] t=%.3fs post_handoff SETCRTC #%d crtc=%u req_fb=%u valid=%u\n",
                    mono_sec(), g_post_log_count, (unsigned)req->crtc_id,
                    (unsigned)req->fb_id, (unsigned)req->mode_valid);
            fflush(stderr);
        }
    }

    return g_real_ioctl(fd, request, arg);
}
