/*
 * Minimal harmless stub for Rockchip librkcrypto.so on Pocket AIS (RK3562).
 *
 * Stock BaseOS binaries (/usr/bin/ppsspp, /usr/lib/libSDL2-2.0.so.0) dynamically
 * link against librkcrypto.so. Inside the Wayland/emmc-bridge sandbox without
 * /dev/tee0, the vendor librkcrypto.so constructor/calls trigger a device reboot.
 *
 * This stub exports only the required symbols, has no .init_array constructor,
 * never touches /dev/tee0, and never calls reboot().
 */

#include <stdint.h>
#include <stdlib.h>

typedef struct {
    void *vaddr;
    void *paddr;
    uint32_t size;
    int32_t fd;
} rk_crypto_mem_stub;

int rk_crypto_init(void) {
    return 0;
}

void rk_crypto_deinit(void) {
}

void *rk_crypto_mem_alloc(uint32_t size) {
    rk_crypto_mem_stub *mem = (rk_crypto_mem_stub *)calloc(1, sizeof(rk_crypto_mem_stub));
    if (!mem) {
        return NULL;
    }
    uint32_t alloc_size = size > 0 ? size : 1;
    mem->vaddr = calloc(1, alloc_size);
    if (!mem->vaddr) {
        free(mem);
        return NULL;
    }
    mem->paddr = mem->vaddr;
    mem->size = size;
    mem->fd = -1;
    return mem;
}

void rk_crypto_mem_free(void *ptr) {
    rk_crypto_mem_stub *mem = (rk_crypto_mem_stub *)ptr;
    if (!mem) {
        return;
    }
    free(mem->vaddr);
    free(mem);
}

int rk_get_random(uint8_t *data, uint32_t len) {
    if (data && len > 0) {
        uint32_t state = 0x9E3779B9u;
        for (uint32_t i = 0; i < len; ++i) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            data[i] = (uint8_t)(state & 0xFFu);
        }
    }
    return 0;
}

int rk_oem_otp_key_cipher(uint32_t key_id, void *cfg, void *in, void *out, uint32_t len) {
    (void)key_id;
    (void)cfg;
    (void)in;
    (void)out;
    (void)len;
    return 0;
}
