/* Stands in for libnvidia-ml.so.1, with the signatures from nvml.h. */
#include <string.h>
typedef struct device *nvmlDevice_t;
typedef struct { unsigned int gpu, memory; } nvmlUtilization_t;
typedef struct { unsigned long long total, free, used; } nvmlMemory_t;
static int started;
int nvmlInit_v2(void) { started = 1; return 0; }
int nvmlDeviceGetHandleByIndex_v2(unsigned int ix, nvmlDevice_t *d) {
    if (!started || ix) return 2;
    *d = (nvmlDevice_t)0x1234;
    return 0;
}
#define CHECK if (d != (nvmlDevice_t)0x1234) return 2
int nvmlDeviceGetName(nvmlDevice_t d, char *name, unsigned int size) {
    CHECK; strncpy(name, "NVIDIA GeForce RTX 3050", size); return 0;
}
int nvmlDeviceGetUtilizationRates(nvmlDevice_t d, nvmlUtilization_t *u) {
    CHECK; u->gpu = 42; u->memory = 7; return 0;
}
int nvmlDeviceGetMemoryInfo(nvmlDevice_t d, nvmlMemory_t *m) {
    CHECK; m->total = 8ull << 30; m->used = 3ull << 30; m->free = 5ull << 30; return 0;
}
int nvmlDeviceGetTemperature(nvmlDevice_t d, int sensor, unsigned int *t) {
    CHECK; if (sensor != 0) return 2; *t = 57; return 0;
}
/* Laptops often don't report power: NVML_ERROR_NOT_SUPPORTED. */
int nvmlDeviceGetPowerUsage(nvmlDevice_t d, unsigned int *mw) { (void)d; (void)mw; return 3; }
int nvmlDeviceGetClockInfo(nvmlDevice_t d, int type, unsigned int *mhz) {
    CHECK; if (type != 0) return 2; *mhz = 1740; return 0;
}
