# VIctory-NVIDIA-Lite

A performance and memory-optimization fork of **VIctory-NVIDIA**, engineered to run the latest flagship Xbox Series X|S titles cleanly at **native 1080p** on mainstream **8 GB VRAM / 16 GB RAM** NVIDIA Windows PCs and laptops.

> **Notice:** This repository contains source code for the compatibility layer only. It contains **no** game files, shaders, keys, or copyrighted assets. You must supply your own legal dump of the title.

> **Windows 10 Startup Crash Fix (Root Signature `0xc00` / `0xc01` / `0x80070057`):**
> Windows 10's built-in D3D12 runtime stops at **Shader Model 6.5**, so Shader Model 6.6 bindless root signatures (`0xc00`/`0xc01`) are rejected on boot and the title crashes during initialization. `victory.exe` now enables the **DirectX 12 Agility SDK (`D3D12SDKVersion = 610`)** — Windows 10 users just need to place `D3D12Core.dll` beside `victory.exe` (see **[Windows 10 Setup (DirectX 12 Agility SDK)](#windows-10-setup-directx-12-agility-sdk)** below). Windows 11 (23H2/24H2+) works out of the box with no extra DLL.

---

## Why This Fork Exists

Upstream builds are primarily tuned for desktop workstations with 32–64 GB of system RAM and 16–24 GB GPUs. On 8 GB VRAM / 16 GB RAM laptops and desktops, that causes:
- Permanent VRAM starvation on Series S 1080p render targets (delaying bindless texture streaming by 50–100+ frames)
- Multi-gigabyte idle staging, snapshot, and shader-container RAM pools triggering heavy Windows pagefile thrashing
- High CPU frame times on the submitting thread (`refreshes`, descriptor heap sweeps, write-watch queries, and `card_steps` planning)

**VIctory-NVIDIA-Lite** focuses on fixing those architectural bottlenecks directly in Rust so native 1080p rendering stays clean, responsive, and stable within 8 GB VRAM / 16 GB RAM budgets.

---

## Current Status: Improvements, Trade-Offs & What's Left

### What Improved
- **Significantly longer continuous stability on 16 GB RAM / 8 GB VRAM laptops:** Proactive WDDM shared-memory and physical-RAM guards allow sessions to clear heavy multi-scene transitions that previously caused immediate `0x887A0005` / `0x887A0007` device removals (longest verified runs now exceed 11+ minutes across multiple heavy scene transitions, with shared GPU memory visibly recovering from ~5.8 GB back down to ~4.96 GB during pressure spikes).
- **Better crash diagnostics out of the box:** Every GPU failure now logs exact local VRAM, WDDM shared VRAM, physical RAM, OS commit, and optional lightweight DRED breadcrumbs even in release builds.
- **Plug-and-play input:** Mouse + keyboard and controller auto-switching works out of the box without manual toggle scripts.

### Current Trade-Offs & Known Downgrades
- **Frametime jitter & ~1–2 FPS dip during heavy scene transitions:** When WDDM shared GPU memory crosses the 78–86% threshold on 16 GB hosts, the faster 250 ms sweeps, `K32EmptyWorkingSet` trims, and aggressive idle texture/window eviction prioritize crash survival over raw throughput. That extra CPU sweep work and occasional re-uploading of evicted resources causes noticeable frametime jitter and a ~1–2 FPS drop in heavy scenes compared to unthrottled runs.
- **Late-session WDDM shared-memory ceiling (`0x8007000E`):** Because Windows caps `NON_LOCAL` shared GPU memory at ~50% of physical RAM (~7.19 GB on 16 GB hosts) regardless of pagefile size, extended multi-zone sessions can still eventually saturate shared GPU memory and fail with `a host command list did not close (0x8007000E)`.

### What's Left (Roadmap)
- **Lower baseline WDDM `NON_LOCAL` footprint:** Reduce steady-state shared GPU memory usage (especially `L0` shared shadow windows and command-allocator working memory) so 16 GB hosts stay comfortably under the 78% throttle threshold without triggering constant sweeps.
- **Smooth frametime pacing:** Amortize sweep work and tighten `K32EmptyWorkingSet` cooldowns/thresholds to eliminate transition stutters and recover the 1–2 FPS overhead.
- **Higher raw native 1080p FPS:** Continue optimizing CPU hot paths on the submitting thread (`refreshes`, `card copies`, `write watch`) to push steady native 1080p gameplay on 8 GB RTX laptops from ~10–12 FPS toward 20–25+ FPS without upscaling or frame generation.

---

## Progress & Optimizations Implemented

### 1. VRAM & Texture Streaming (8 GB GPU Fixes)
- **Fixed Series S 1080p Render-Target Reserve Lock (`resource.rs`):** `targets_kept()` previously waited for render targets to exceed `1,536 MiB` (tuned for 1440p/4K) before settling. Series S 1080p peaks around `~1,340 MiB`, permanently locking `~1.7 GB` of phantom VRAM and starving textures. Lowered the settle floor to `(most / 3).min(1024 MiB)`, cutting first-time bindless texture upload delay from **~55.5 frames (105 max) → 0.4–0.8 frames**.
- **Smaller Pool Blocks & Tighter Idle Caps (`pool.rs`):** Reduced texture/staging pool block size from `64 MiB` → `32 MiB` and capped idle VRAM/staging pools (`SPARE_KEPT` and `STAGING_KEPT`) so freed texture memory returns to D3D12/WDDM instead of hoarding up to 4 GiB.
- **Sharp 1080p Loading Cards & UI (`resource.rs`):** Restricted `VICTORY_TEXTURE_DROP_MIPS` (`drop_for`) to large power-of-two 3D streaming textures (`>= 1024×1024`, `>= 8` mips), leaving `1920×1080` loading cards and 2D UI artwork at full native resolution.
- **Specular Reflection Stand-In Fix (`draw.rs`):** Added `1×` half-resolution `DXGI_FORMAT_R32_FLOAT` depth matching for `Role::Miss` so Series S reflection miss shaders match cleanly.
- **Cut Texture-Pass CPU & Lock Contention (`draw.rs`):** Trimmed redundant static-texture fingerprint rechecks (`RECHECK_FRAMES = [4, 40]`), reducing unchanged rechecks by ~98% and halving texture-queue lock waits.

### 2. Host RAM, WDDM Shared GPU Memory & Stability (16 GB Host Fixes)
- **Zero-Heap Shader Container Mapping (`pipeline/known.rs`, `pipeline.rs`):** Memory-mapped `known-shaders.bin` read-only via `MapViewOfFile` so raw shader containers are demand-paged from disk (~0 bytes private heap RAM instead of ~200 MB).
- **Capped Idle Upload & Snapshot Pools (`host/send.rs`, `shadow.rs`):** Capped `host/send.rs` spare upload buffers to `128 MiB` (down from `768 MiB`) on `<= 32 GiB` hosts, and wired `VICTORY_SNAPSHOT_POOL_MB` into `shadow::give_back()`.
- **WDDM Shared GPU Memory (`NON_LOCAL`) Pressure Tracking (`residency.rs`, `host.rs`, `resource.rs`, `pool.rs`):** Windows hard-caps Shared GPU Memory (`DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL`) at ~50% of physical RAM regardless of pagefile size. Added percentage-based tracking with hysteresis (pressured at **78%** / clears below **70%**, critical at **86%**):
  - Stops staging-pool growth at 78% and pauses speculative bindless texture prefetch at 86%.
  - Accelerates `sweep()` from `1000 ms` → `250 ms` under shared-memory pressure, lowers idle retention (`1,000 ms` / `500 ms`), and evicts idle textures/pool blocks back to WDDM before hitting 100%.
- **Proactive Physical-RAM Working-Set Trimming (`residency.rs`):** When free physical RAM drops below **15%** of total RAM (clamped `1.5–4 GiB`) while OS commit still has `>= 4 GiB` free, trims cold CPU pages via `K32EmptyWorkingSet` (rate-limited to once per 5 s) so pinned WDDM/D3D12 allocations do not starve on 16 GB hosts with large pagefiles.
- **Percentage-Based Hardware Scaling (`residency.rs`, `host.rs`):** Scaled OS commit reserves, in-flight `late_most()` list caps (`16 lists/GiB`, clamped `128–512`), and prelude allocator pools (`8/GiB`, clamped `64–256`) proportionally to host memory instead of hardcoded caps, and stopped 8 s allocator-trim thrashing when OS commit is healthy.
- **Descriptor UAF & Memory-Stack Fixes (`descriptor/host.rs`, `host.rs`, `xmem`):** Fixed `HostHeap::slots_showing()` to scan `dynamic_kept` (preventing `slot_evict` GPU UAF), enabled the long-session memory-trimming stack by default, and ported upstream stability fixes (placed-view texture pinning, async timestamp fencing, split-submission slot release, physical page reuse).

### 3. CPU Frame-Time, Controls & Diagnostics Improvements
- **Cached Buffer Sweeps & Packed Descriptor Allocator (`draw.rs`, `descriptor/host.rs`):** Added `BufferSweep` per-part cached spans (cutting `heap buffers` pass time from `~14–16 ms` → `~1–2 ms`) and replaced the 256 KiB `Vec<bool>` dynamic-slot tracker with a 32 KiB L1-resident `DynamicBits` packed `u64` bitset.
- **Faster Write-Watch & Refresh Pipeline (`watch.rs`, `shadow.rs`, `host.rs`):**
  - Binary-search `Journal::order_ahead` / `covers_ahead` indexing and `RefreshRanges` gap skipping + `last_ahead` cache.
  - Chunk-batched `JOURNAL` `RwLock` acquisitions per 64-item refresh chunk (~64× fewer `RwLock` acquisitions/frame).
  - Converted `Shadow::copied` to `RwLock<CopiedState>` (removing mutex contention across parallel refresh workers) with an O(dirty pages) `copy_stale` fast path.
  - Deduplicated failed `GetWriteWatch` queries and pre-filtered guarded blocks in `watch.rs::ask_rest`.
- **Offloaded Release, Parallel Read-Backs & Presentation (`host/release.rs`, `texback.rs`, `host/card_steps.rs`, `dxgi.rs`):**
  - Offloaded deferred resource destruction off the relay/submit threads and added async bury reaping, batched snapshot copies, 32-slot keep locks, and SRV binding cache.
  - Converted `texback::TICKETS` to `RwLock` with parallel `land_many` and eliminated ~2,975 per-frame `list.deferred()` locks/allocations in `card_steps.rs`.
  - Enabled DXGI tearing support for immediate presentation and deterministic static sampler priming.
- **Seamless Mouse & Keyboard + Controller Controls (`gameinput.rs`, `F1` menu):** Enabled MnK by default with automatic switching between keyboard/mouse and controller (`F1` frees the mouse and opens settings).
- **Release-Build Crash Telemetry (`host.rs`):** Allowed `VICTORY_D3D12_DRED=light` and `=faults` in release builds and added a full `host GPU failure memory snapshot` (free physical RAM, OS commit, local VRAM, WDDM shared VRAM, shadow spans, staging, preludes, allocator trims) on any GPU failure.
- **Release Profile (`Cargo.toml`):** Enabled `lto = "thin"` for release builds.

---

## How to Submit Issues & Where to Find Logs

> **Strict Rule:** Never upload game files, dumps, shaders, save data, or copyrighted assets/screenshots in an issue. Share **logs, hardware specs, and sanitized telemetry only**.

### 1. System & Build Info to Include
- **Commit / build:** Output of `git rev-parse --short HEAD` (or release tag).
- **Hardware:** GPU model & VRAM, NVIDIA driver version, CPU, total physical RAM, Windows version & build (e.g., Windows 11 24H2), and Windows pagefile size.
- **Launch command & flags:** Exact CLI flags and any `VICTORY_*` environment variables used (e.g., `--console series-s`, `--fps`, `--texture-room-pct`, `--drop-mips`), plus whether caches were cold or warm.
- **What happened:** What you were doing (boot, menu, scene transition, active gameplay), how long the session ran before the issue, and whether it is reproducible.

### 2. Required Logs & Where to Find Them
Please attach or paste the relevant sections from these logs:

1. **Runtime / GPU Log (most important):**
   - **Where to find it:**
     - If launched via `victory play`, it is saved automatically in the **`logs\`** folder next to `victory.exe` (or the path set in `VICTORY_LOG_FILE`).
     - If launched directly via `victory.exe run ...`, capture stdout/stderr to a file:
       ```powershell
       $env:VICTORY_D3D12_DRED = "light"
       .\target\release\victory.exe run "path\to\game_scarlett_master.exe" --console series-s --execute *>&1 | Tee-Object -FilePath run.log
       ```
       *(Setting `VICTORY_D3D12_DRED=light` is recommended for crash reports—it works in release builds with minimal overhead.)*
   - **What to include from it:**
     - The **first ~60–80 lines** (startup config, console profile, wave lanes, TDR settings, active flags).
     - The **last ~50–80 lines before the crash/stutter** (recent `fps, ... ms/frame`, `preparing per frame`, `WDDM shared GPU memory pressure`, and `trimmed process working set` lines).
     - The **error & memory snapshot block** at the end (`ERROR victory_gpu::host: host GPU failure memory snapshot ...`, `device-removed data` / `breadcrumbs`, and the HRESULT such as `0x887A...` or `0x8007000E`).

2. **Crash Log (`crashes.log`):**
   - **Where to find it:** Inside your player/storage directory next to the `temp` folder (`<storage-folder>\<title-id>\crashes.log`).
   - **What to include:** Any stack trace or exception entry matching the timestamp of your crash.

3. **Windows Event Viewer (for GPU resets or out-of-memory crashes):**
   - **Where to find it:** Press `Win + X` → **Event Viewer** → **Windows Logs → System**, and look at the exact timestamp of the crash.
   - **What to include:** Note whether any **`Display` / `nvlddmkm`** (Event ID `4101` or `153`) or **`Resource-Exhaustion-Detector`** (Event ID `2004`) entries appeared, and paste their message text if present.

---

## Building from Source

### Requirements
- **Windows 11 (x64, 23H2/24H2+ recommended)** — Shader Model 6.6 is built into the OS; no extra D3D12 DLL required
- **Windows 10 (x64, 22H2 / build 19045+)** — supported via the **DirectX 12 Agility SDK** (see setup steps below)
- NVIDIA GeForce RTX GPU with recent drivers (8 GB VRAM supported; 16 GB+ system RAM recommended, SSD strongly recommended)
- [Rust](https://rustup.rs) toolchain and [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) (*Desktop development with C++*)

### Windows 10 Setup (DirectX 12 Agility SDK)
If you are on **Windows 10** and see a crash on boot with `root signature: Unsupported bit-flag set (root signature flags c01)` / `E_INVALIDARG (0x80070057)` or `DXGI_ERROR_SDK_COMPONENT_MISSING (0x887E0003)`:

1. Download **[Microsoft.Direct3D.D3D12 1.610.5](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.610.5)** from NuGet (click **Download package** on the right side to save the `.nupkg` file).
   - *Important:* The DLL version **must** match `1.610.x` (`D3D12SDKVersion = 610`). Using a different major Agility SDK version (e.g. `1.614` or `1.620`) will not match `victory.exe`'s exported version.
2. Rename the downloaded `.nupkg` file extension to `.zip` and extract it.
3. Create a folder named `D3D12` in the **same folder as `victory.exe`**.
4. Copy `build\native\bin\x64\D3D12Core.dll` from the extracted archive into `D3D12\D3D12Core.dll`:
   ```text
   <your-folder>\
   ├── victory.exe
   └── D3D12\
       └── D3D12Core.dll
   ```
5. Ensure Windows 10 is updated to **22H2 (build 19045)** or newer and your NVIDIA GPU drivers are up to date, then launch `victory.exe` normally. (Alternatively, upgrading to Windows 11 23H2/24H2+ removes the need for `D3D12\D3D12Core.dll` altogether.)

### Build Commands
```powershell
git clone https://github.com/Dipuuu111/VIctory-NVIDIA-Lite.git
cd VIctory-NVIDIA-Lite
cargo build --release --locked -p victory
```

The compiled executable is placed at `target\release\victory.exe`.

### Running
Place `victory.exe` alongside your own dump's `game_scarlett_master.exe` (or pass its path directly):
```powershell
.\target\release\victory.exe run "path\to\game_scarlett_master.exe" --console series-s --execute
```
- **F1** — In-game settings overlay
- **F3** — Live performance, draw-call, and memory stats overlay

---

## Credits & Acknowledgements

This fork builds directly on the hard work of the community:
- **VIctory** and **XCL** — the core Xbox compatibility layer and original project.
- **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)** — the upstream NVIDIA fork this repository is based on.
- **[XaviFortes/VIctory-RDNA](https://github.com/XaviFortes/VIctory-RDNA)** — inspiration for `BufferSweep` cached spans, `DynamicBits`, parallel `texback::land_many`, and `Journal::order_ahead`.
- **Dark-Victory** and other community contributors — low-RAM/VRAM tuning concepts.
