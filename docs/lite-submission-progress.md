# Lite submission progress

The target is stable native 30 FPS with correct rendering on the Ryzen 7 5800H, RTX 3070 Laptop 8 GB and 16 GB RAM. The changes here were validated offline. The earlier bridge has only whole-session markers, and the graphics and frame-time outcomes still require matched gameplay. [Head and snapshot pool validation](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/integration/lite-head-snapshot/docs/lite-offline-validation.md)

## Snapshot interval sweep

Lite used to allocate a fresh vector after subtracting each already-declared range under the shadow's pending-write lock. Leafy's upstream sweep collects intersecting ranges once, sorts them and emits the uncovered intervals in a single pass. Small and degenerate cases retain the pairwise path. This port carries Lite's `has_pending` publication and the existing flight and snapshot lifetimes. The legacy pairwise implementation remains the comparison oracle in the regression tests. [Upstream patch by VlREX](https://github.com/101Leafy/victory-leafy/commit/59d7b9fe20e4a972ffd6626fc5b8365bb4f3ca76)

The 37 shadow tests passed, including range equivalence at the threshold, sparse intervals, overlapping and degenerate spans, and the existing relay overlap cases. The Windows release build passed. A release-optimized synthetic benchmark alternated both algorithms over nine pairs of disjoint-range cases and checked identical results.

| Pending ranges | Previous median | Sweep median |
| ---: | ---: | ---: |
| 8 | 0.332 µs | 0.336 µs |
| 32 | 1.861 µs | 0.595 µs |
| 128 | 46.860 µs | 1.469 µs |
| 1,024 | 962.589 µs | 5.956 µs |

These figures measure interval bookkeeping. The captured gameplay logs report about 235 MiB of snapshot payload per frame but lack the distribution of input interval counts by shadow. The copy volume and synchronization semantics are the same on this branch.

## Follow-up validation

- The descriptor regression verified GPU-visible offset, bounds, rewrite and null behavior in both descriptor copy modes. A raw multi-record `ExecuteIndirect` test narrowed the held-compute failure to the AMD iGPU on this laptop. The RTX 3070 and WARP ran all records. The optional joined-compute path now records every dispatch individually, and all 433 GPU tests in that branch passed outside the ignored set. Four inherited shader tests also passed on the RTX 3070 when selected explicitly. [GPU test results](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/optimization/lite-gpu-tests/docs/lite-gpu-test-progress.md)
- Two regressions caught missing texture readback dependencies in submission joining and card-side fill preparation. The isolated change adds those ranges to the existing checks. [Texture readback ordering](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/optimization/lite-texture-ordering/docs/lite-texture-ordering.md)
- An AVX2 streaming-store prototype improved the 96 MiB synthetic copy-and-compare case but slowed two cache-resident cases. The diagnostics build records actual batch sizes and texture admission failures so the next capture can distinguish these workloads. The copy prototype remains isolated. [Snapshot batch diagnostics](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/optimization/lite-snapshot-profile/docs/lite-snapshot-profile.md)

## Prioritized backlog

| Priority | Evidence and next discriminator |
| --- | --- |
| 1. Fills that read GPU-produced data | The last three Lite meters show about four settles per frame, all attributed to CPU fills of upload memory. The associated settle wait was 84–93 ms per frame. `VICTORY_RELAY=2` is already the range-specific behavior when the variable is unset. Existing `VICTORY_CARD_STEPS=1` can move fills onto the card, but upstream observed distorted geometry when the title rewrote constants late. The upstream learner starts guarding pages after the first stale frame. Keep this switch out of scored candidates until a trace can identify and preserve the relevant write/read ordering. [Upstream late-writes investigation](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/fc0a483653d3f5902f3dd5891dc5693d94428082) |
| 2. Snapshot and relay work | Compare the interval sweep and pool independently. Profile batch size and relay landing with a marked run. The upstream staging-inside-flight port removed a measured fetch wait on the same GPU model while reviewers reported no frame-time gain and extra GPU work. It also has a separate staging allocation. Defer adopting it until the fetch wait is on the critical path. [Upstream relay staging experiment](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/55d4f74d45bf3a583e86d80b77d782a47584b788) |
| 3. Residency and texture queue | Lite had 14,514 due slots while the local texture room meter reported room. A profile capture can distinguish the upload guards. Lite already resets evicted texture usage stamps and pools preludes. Sweep timing and staging residency should guide further changes. [Texture admission diagnostics](https://github.com/BR1WA/VIctory-NVIDIA-LowSpec/blob/optimization/lite-upload-telemetry/docs/lite-offline-validation.md) |
| 4. Descriptor and command submission | Late meters show about 4,280 indirect executions per frame, with about 2,825 separated by binding changes and zero eligible merges. Broadening the merge can change GPU-visible state. Trace bound descriptors and allocation lifetime before changing merge/cap/reuse policy. |
| 5. Face, foliage and wave translation | Compare identical camera views with the head scheduling variant first. Trace missing dispatches and shader-visible descriptors. An LDS patch on the NVIDIA branch depends on a guard Lite lacks. The foliage ray-miss path changes lighting in a specific builder-off configuration. |

## Compared implementations

- Xenia uses a tiled D3D12 shared-memory resource when the driver supports it. Upload-buffer requests are associated with submission numbers. A similar memory layout in Lite would require accounting for live CPU/GPU aliases and title-visible write ordering. [Xenia shared memory](https://github.com/xenia-project/xenia/blob/master/src/xenia/gpu/d3d12/d3d12_shared_memory.cc)
- DXVK's staging allocator suballocates small slices and recycles underlying buffers. Its D3D9 path caps staging bytes in flight and waits for the corresponding fence only when needed. A byte watermark would complement Lite's list-count limit, after measuring the bytes each flight actually retains. [DXVK staging allocator](https://github.com/doitsujin/dxvk/blob/master/src/dxvk/dxvk_staging.cpp) · [DXVK D3D9 staging limit](https://github.com/doitsujin/dxvk/blob/master/src/d3d9/d3d9_device.cpp)
- VKD3D-Proton batches preprocessing for D3D12 indirect commands through Vulkan device-generated commands. Its releases show workloads can benefit when state changes still permit that backend to batch. Lite records native D3D12 commands and must preserve the captured title's binding transitions. [VKD3D-Proton changelog](https://github.com/HansKristian-Work/vkd3d-proton/blob/master/CHANGELOG.md)
- RPCS3 separates queue submission from a monotonically numbered completion event. A completion watermark is relevant to relay ownership, but Lite also has CPU-visible write-back completion after its GPU fence. Both milestones matter. [RPCS3 Vulkan command stream](https://github.com/RPCS3/rpcs3/blob/master/rpcs3/Emu/RSX/VK/VKCommandStream.h)
