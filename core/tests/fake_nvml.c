/* Stands in for libnvidia-ml.so.1, with the signatures from nvml.h. */
#include <string.h>
typedef struct device *nvmlDevice_t;
typedef struct { unsigned int gpu, memory; } nvmlUtilization_t;
typedef struct { unsigned long long total, free, used; } nvmlMemory_t;
static int started;
int nvmlInit_v2(void) { ++started; return 0; }
int nvmlDeviceGetHandleByIndex_v2(unsigned int ix, nvmlDevice_t *d) {
    if (!started || ix > 1) return 2;
    *d = (nvmlDevice_t)(0x1234ul + ix);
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

#include <unistd.h>
#include <stdlib.h>
#include <stdint.h>
typedef struct { unsigned int pid; unsigned long long usedGpuMemory; unsigned int gpuInstanceId, computeInstanceId; } nvmlProcessInfo_t;
typedef struct { unsigned int pid; unsigned long long timeStamp; unsigned int smUtil, memUtil, encUtil, decUtil; } nvmlProcessUtilizationSample_t;
int nvmlShutdown(void) { if(started>0)--started; return 0; }
int nvmlDeviceGetCount_v2(unsigned int *n) { if (!started) return 1; *n=2; return 0; }
static unsigned int graphics_pid(void) {
    const char *value=getenv("STRATA_FAKE_GRAPHICS_PID");
    return value ? (unsigned int)strtoul(value,0,10) : 0;
}
static int processes(nvmlDevice_t d, unsigned int *n, nvmlProcessInfo_t *out,int graphics){
    unsigned int pid=(unsigned int)getpid(), child=graphics_pid();
    int first=d==(nvmlDevice_t)0x1234, second=d==(nvmlDevice_t)0x1235;
    if(!first&&!second) return 2;
    unsigned int need=first&&graphics&&child?2:1;
    if(*n<need){*n=need;return 7;}
    out[0]=(nvmlProcessInfo_t){pid,first?(64ull<<20):(32ull<<20),UINT32_MAX,UINT32_MAX};
    if(need==2)out[1]=(nvmlProcessInfo_t){child,16ull<<20,UINT32_MAX,UINT32_MAX};
    *n=need;return 0;
}
int nvmlDeviceGetGraphicsRunningProcesses_v3(nvmlDevice_t d,unsigned int *n,nvmlProcessInfo_t *out){return processes(d,n,out,1);}
int nvmlDeviceGetComputeRunningProcesses_v3(nvmlDevice_t d,unsigned int *n,nvmlProcessInfo_t *out){return processes(d,n,out,0);}
int nvmlDeviceGetProcessUtilization(nvmlDevice_t d,nvmlProcessUtilizationSample_t *out,unsigned int *n,unsigned long long last){
    int first=d==(nvmlDevice_t)0x1234, second=d==(nvmlDevice_t)0x1235;
    unsigned int child=graphics_pid(), need=first&&child?2:1;
    if(!first&&!second)return 2;
    if(*n<need){*n=need;return 7;}
    out[0]=(nvmlProcessUtilizationSample_t){(unsigned int)getpid(),last+100,first?42:75,9,5,0};
    if(need==2)out[1]=(nvmlProcessUtilizationSample_t){child,last+100,4,2,20,0};
    *n=need;return 0;
}
