# GPU processes

Open **Vitals → Processes → GPU**. Apps are grouped using the same verified process identities as CPU and Memory. The list updates about every two seconds while visible; switching tabs or closing the panel stops GPU process sampling and releases the driver query.

- **GPU %**: the busiest reported engine (graphics/compute, video encode/decode, or other exposed engine), normalized to its capacity. This is not a sum across engines or adapters.
- **GPU mem**: driver-reported memory attributed to known clients. This can include shared system memory, nonresident allocations, or resident-only counters depending on the driver. Shared allocations can overlap across apps; totals need not equal physical VRAM use.
- **—** means not measured. **≥** means a known contribution with incomplete coverage. Partial and unavailable states are not idle readings.

## Availability

Linux: NVIDIA's NVML graphics and compute process APIs and utilization counters on supported proprietary drivers; AMD/Intel DRM fdinfo engine and memory counters when exposed by the kernel and readable by the current user. Other drivers, restricted processes, older drivers and unexposed metrics may be partial or unavailable. No elevated privileges are requested.

Windows: WDDM GPU Engine and GPU Process Memory performance counters, when supported and accessible. MacOS: per-process GPU metrics are currently unavailable. Ordinary system-level GPU information remains independent.

Driver calls can take longer than the sampling budget. A separate bounded, single-in-flight GPU worker prevents these calls from slowing the normal CPU and memory sampler; outdated results are discarded on tab changes.
