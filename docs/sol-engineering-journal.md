# SOL Engineering Journal — VIctory-NVIDIA-LowSpec (8 GB RTX 3070 / 16 GB RAM)

Base: `1cea0cf4` (immutable overnight Lite integration candidate `target/lite-overnight-integration`, parent `71ea82bf`).
Work branch / worktree: `sol/core-impl` at `target/sol-work` (shared Cargo target dir `target/sol-build` due to ~8.38 GiB free on `C:`).
Hardware target: AMD Ryzen 7 5800H + NVIDIA GeForce RTX 3070 Laptop GPU (8 GB VRAM, DXGI local budget ~7,250 MiB) + 16 GB RAM.

---

## Entry 1 — Baseline Verification & Upstream Research (2026-11-29)

### Baseline Offline & Hardware State (`1cea0cf4`)
- Verified `BR-overnight-03` reduction (`node benchmarks/architecture-2026-11-29/reduce.cjs`):
  - A: `4.764` native FPS (p50 `210.02 ms`, GPU active `151.70 ms`, fill wait `78.3 ms` / 4 fills, snapshots `52.6 ms` / `235.3 MiB`, range retire `17.68 ms`).
  - B: `4.387` native FPS (p50 `229.08 ms`, GPU active `168.31 ms`, fill wait `93.0 ms` / 4 fills, snapshots `54.0 ms` / `240.3 MiB`, range retire `18.06 ms`, `4,990` draws).
  - C: `4.537` native FPS (p50 `218.27 ms`, GPU active `161.32 ms`, fill wait `86.8 ms` / 4 fills, snapshots `52.1 ms` / `240.4 MiB`, range retire `18.32 ms`, `4,153` draws).
  - Low-draw tail: `30.000` FPS (`18.54 ms` GPU active).
- Verified `victory-gpu` unit suite on `sol/core-impl` (`target/sol-work`):
  - `cargo test --offline --locked -p victory-gpu --lib`: **440 passed, 0 failed, 35 ignored** (`16.52 s`).
  - `cargo test --offline --locked -p victory-gpu --lib --features diagnostics replay`: **24 passed, 0 failed** (`0.05 s`).
  - Explicit RTX 3070 GPU test `a_result_caught_in_between_is_put_right` (`VICTORY_RELAY=2 VICTORY_RELAY_COPY=1 VICTORY_FETCH_CHECK=1 VICTORY_CARD_BUFFERS_MIN_MB=1 VICTORY_CARD_NAME=NVIDIA`): **PASSED** (`0/12 wrong`, `0/12 undone`, `24 checked`, `12 suspect`, `12 put right`, `2.54 s`).
  - `host::card_steps`: **9 passed, 0 failed, 1 ignored** (`0.12 s`).

### Log Audit Findings (`BR-overnight-03/victory.log`)
1. `default_card_limits_mb(7250)` configures `card_buffers_min_kb=16384` (16 MiB) and `card_buffers_max_mb=1305`. Only 8 `host copy is in the card` lines occurred (466 MiB total at 19:16:46; ~1,313 MiB local VRAM headroom left unused under the 90% line), and 0 buffers were refused.
2. Meanwhile, `247.1 MiB` of CPU-compared ranges came from `394` buffers, of which **215.3 MiB (87%)** sat in **1..16 MiB buffers** invisible to `card_buffers` due to the `16 MiB` floor.
3. Process entered `residency::pressured()` at 19:07:42 (`physical_free_mib=2875`) and stayed pressured, pinning `give_back` to `PRESSURED_SNAPSHOT_BYTES = 32 MiB` while frames snapshotted ~240 MiB — causing ~200 MiB/frame of synchronous `VirtualAlloc`/`VirtualFree` (`drop(gone)`) inside `Shadow::copy_back_done` on `relay_worker` before `LINE_LANDED.notify_all()` (~18 ms/frame critical-path delay).
4. Notice `1cea0cf4` already contains `3e447ab4` (`RwLock` on `Shadow::copied`), `0c717091` (`host/release.rs`, `host/refresh_ranges.rs`), and `6bb384e4`.

### Live Upstream Inspection (`2026-11-29`)
Checked `Dipuuu111/VIctory-NVIDIA-Lite` (`14dc9b0`), `trustno1-coder/VIctory-NVIDIA` (`cec481f`), and `101Leafy/victory-leafy` (`4a7cf6c`), all GPL-3.0:
- `101Leafy` `75c463d0`: **Correctness bugfix** in `shadow::holding` / `register` — re-registering a buffer `<= 1 MiB` leaves `BIG_BUFFERS`, and `BIG_BUFFERS` hits check `map.get(k).end >= end`. (Must adopt before modifying `shadow` placement!)
- `wtry-gta` / `trustno1 #1925` via `Leafy` `2419fb13` & `efe9013e`: `execute_sync_internal` uses `execute_own` + `relay_wait` (no full `submit` settle lock!) and `ask_once_all` parallelizes write-watch queries.
- `CLHelper` / `Lite` PR #6 `f6e5f7d4` (`VICTORY_AMBIENT_LEAN`): wave-32 gather (`gather_wide`), 256-thread tree mean (`mean_wide`), and redundant same-list gather elision; includes byte-exact RTX compute shader bench.
- `CLHelper` / `Lite` PR #7 `614607de` (`VICTORY_SECTION_MB`): splits huge sections into bounded `n MiB` sections to reduce Windows large-page section-lock stalls on map/unmap.
- `trustno1` `05d1c564` / `4ffb47bb` / `d7c2d8a7` / `b214e008` / `263815fd`: foliage wave64 fallback, depth twins upfront, next-fit descriptor scan, 393,216 dynamic slots, `card_steps` `reads` mut fix.
- `Dipuuu111` `503f6a0e` / `008a1712` / `79777405`: WDDM `NON_LOCAL` budget tracking and working-set trimming (note `Dipuuu111`'s `79808751` warns aggressive 250ms trimming trades 1–2 FPS jitter once `NON_LOCAL > 78%` — reducing L0 footprint via Priorities 1 & 2 avoids crossing 78%).

---

## Entry 2 — Priority 5 Completed: Off-Critical-Path Dead Snapshot Release (2026-11-29)

- Root cause confirmed: `Shadow::copy_back_done` called `give_back(bytes)` -> `drop(gone)` synchronously inside `Host::relay_land` **before** `LINE_LANDED.notify_all()`, while `trim_snapshots()` called `drop(gone)` on the submitting thread during 1 Hz `sweep()`. Under host physical RAM pressure (`PRESSURED_SNAPSHOT_BYTES = 32 MiB`), retiring ~200+ MiB/frame stalled wakeups (~18 ms/frame in `BR-overnight-03`).
- Fix implemented (`crates/victory-gpu/src/host/release.rs`, `shadow.rs`, `host.rs`):
  - Added `Batch::push_bytes` and byte-tracked worker backlog (`QUEUED_BYTES`, soft caps 768 / 384 / 256 MiB normal / limited-RAM / pressured, 0 on `critical_commit()`, idle-worker handoff when `prev == 0`, `QUEUED_BATCHES = 8`). Fixed potential atomic underflow by guarding `cap == 0` separately from queued reserve accounting.
  - Refactored `Shadow::copy_back_done_releasing`, `give_back`, and `trim_snapshots` via shared `release_snapshots` helper so freed `gone: Vec<Vec<u8>>` buffers are deferred into `release::Batch` and dispatched **after** `LINE_LANDED.notify_all()`. `pending`, `flights`, `has_pending`, and `before` locks still retire synchronously prior to `LINE_LANDED`.
- Verification & synthetic contention benchmark (`target/sol-work`):
  - Unit tests (`cargo test --offline --locked -p victory-gpu --lib release`): **6 passed, 0 failed**.
  - Synthetic 240 MiB/frame `retain_small_snapshots` + `Condvar` wakeup benchmark (`bench_off_critical_path_snapshot_release`, avg over 10 rounds):
    - Sync inline: `6853 us` critical path (`6869 us` wake).
    - Off-critical-path batch: `5 us` critical path (`14 us` wake).

---

## Entry 3 — Step 4 Completed: TextureQueue Indexed Frontier, Clean Refresh Pruning & CopiedState Summary (2026-11-29)

- **TextureQueue Indexed Frontier (`crates/victory-gpu/src/descriptor/host.rs`)**:
  - Replaced full `BTreeMap<u32, Waiting>` scan + full `Due` copy+sort under the queue `Mutex` with incremental `active_frame` frontier (`due_again`, `due_fresh`, `due_written`, `future`, `kind_counts`), taking top `max` via `BTreeSet` double-ended iterators in `O(max + woken log N)`.
  - Verified bit-for-bit parity against O(N) brute-force reference (`ref_due_and_census`) across an 8,000-op randomized differential oracle (`texture_queue_differential_oracle_matches_reference_across_operations`) covering frame jumps, rewinds, `later`/`partly`/`recheck`/`hold`/`retry_growth`/`room`/`done`/`remove`, and `QueueMarks`.
  - 40,000-slot benchmark (`bench_texture_queue_40k_selection`, 200 passes, `max = 300`): **old full scan `3750.34 ms` (`18,751.7 us/pass`) -> indexed frontier `13.17 ms` (`65.8 us/pass`)** (**285x faster**).
- **Alias-Aware Selective Copy Invalidation & Relay Index (`crates/victory-gpu/src/inplace.rs`, `host.rs`)**:
  - Added lock-free `PAGES_TWICE` fast check + `inplace::has_aliases_in(start, end)`.
  - Added `Batch::title_written_at(dst, len)` so non-aliased `Step::Copy` steps only flush/invalidate shadows whose `[start, start+len)` spans overlap `[dst, dst+len)` instead of discarding `self.ahead` across all untouched shadows 12 times/frame.
  - Folded sibling `relay_pc_writes` O(1)-indexed shadow grouping (`1ce4f08d`).
- **64-Page `CopiedState` Zero Summary (`crates/victory-gpu/src/shadow.rs`)**:
  - Added per-64-page zero counters (`chunks: Vec<u8>`) + `all_seen` range helper used by `Shadow::nothing_new_in`.
  - 174 MiB `all_seen` benchmark (`bench_copied_state_174mb_all_seen`, 2,000 checks): **slice scan `224.47 ms` -> chunk summary `3.95 ms`** (**56.8x faster**).
- Full `victory-gpu` test suite: **447 passed, 0 failed, 38 ignored**.

---

---

## Entry 4 — Priority 1 Completed: Hardware Placement Matrix & `CardRo` Lazy Read-Only VRAM Promotion (2026-11-29)

- **Hardware Calibration Matrix on RTX 3070 Laptop GPU (`scripts/bench/rtx_placement_probe.cpp`, `8018 MiB VRAM`)**:
  - **1–2 MiB**: Fits RTX 3070's 4 MiB L2 cache if rewritten every pass (`1 MiB Reuse=64`: L0 `0.424 ms` vs `L1_100%` `0.441 ms` = `0.96x`), whereas immutable / sparse-dirty (`L1_0%` `0.007–0.011 ms`) wins **14x–38.6x**.
  - **4 MiB L2 cliff**: At `Reuse=4` (`L0 1.595 ms` vs `L1_0% 0.025 ms` = **64.92x**, `L1_100% 0.662 ms` = **2.41x**); at `Reuse=64` (**74.92x**).
  - **8–32 MiB (`Stride=1` & `Stride=64`)**: `16 MiB Reuse=4 Stride=64`: L0 `30.380 ms` vs `L1_0% 0.287 ms` (**105.96x**) / `L1_100% 2.793 ms` (**10.88x**); `32 MiB Reuse=16 Stride=64`: L0 `710.261 ms` vs `L1_0% 7.712 ms` (**92.10x**).
  - Crucial insight: placing writable `1..16 MiB` buffers into eager `Card` would allocate `before` hash twins + run 200+ compare/hash dispatches + trigger relay fetches (`34 ms`), whereas promoting reused **read-only** buffers into a read-only `DEFAULT` VRAM replica (`CardRo`) achieves VRAM speedups while adding zero `before` twins, zero compare dispatches, and zero relay fetches.
- **Implementation (`shadow.rs`, `host.rs`, `descriptor.rs`, `descriptor/host.rs`, `draw.rs`)**:
  - Added `CardRo` (`RoState`, `ro_buffer` with `D3D12_RESOURCE_FLAG_NONE`, `RO_EPOCH`, `RO_BYTES`, `RO_LIVE` (`Weak<Shadow>`), `RO_DIRTY`, `RO_DIRTY_FLAG`), preserving `let_go_idle` `Arc::strong_count == 1` invariant and `read_buffer_references()`.
  - Hardware-calibrated promotion thresholds in `Shadow::note_read()`: `>= 4 MiB` at 4 reads; `1..4 MiB` watched at 8 reads with auto-demote+poison if 3+ half-buffer rewrites occur (`ro_full_updates >= 3`). Bounded by `14%` VRAM budget (`256..1024 MiB`, overridable via `VICTORY_CARD_RO_MB`) and `<82%` total VRAM used, with pressure eviction under `85% -> 82%` in `host::sweep()`.
  - Partial CPU update propagation via `update_free` -> `note_ro_updated` -> `Host::card_before` (`take_ro_dirty`) `CopyBufferRegion` + `COPY_DEST -> COMMON` transition.
  - Coherent GPU-write demotion & poison (`mark_written` / `buffer_uav` / `gpu_writes` / `writing`) triggering `descriptor::host::rebind_resource` across pinned `Arc<HostHeap>` title slots and `ro_epoch`/`ro_version` invalidation across `ListViews`, `fresh_tables`, and `root_srv_slots`.
  - Direct GPU VA consumers (`root_view`, `IASetVertexBuffers`, `IASetIndexBuffer`, `indirect` args/counter) retain `list.keep(&ro_buf)` so retired `ro.buffer` instances cannot drop before GPU execution.
- **Verification on RTX 3070 (`10de:249d`, `VICTORY_TEST_HIGH_PERFORMANCE=1`)**:
  - `shadow::card_ro_tests`: **3 passed, 0 failed** (`card_ro_promotes_syncs_and_updates_dirty_ranges`, `card_ro_gpu_write_demotes_poisons_and_rebinds_heap`, `card_ro_high_churn_under_4mb_auto_demotes`).
  - `shadow::card_ro_tests::bench_card_ro_rtx3070_read_throughput` (`8 MiB x16` non-DCE strided compute gather on `10de:249d`): **L0 = `129.73 ms`, CardRo = `1.62 ms` (`80.11x` speedup)**, byte-exact checksum verified.
  - `host::upcheck::tests::a_result_caught_in_between_is_put_right` (`VICTORY_RELAY=2 VICTORY_RELAY_COPY=1 VICTORY_FETCH_CHECK=1 VICTORY_CARD_BUFFERS_MIN_MB=1 VICTORY_CARD_NAME=NVIDIA`): **PASSED** (`0/12 wrong`, `0/12 undone`, `[24, 12, 12]`).
  - `descriptor::host`: **53 passed, 0 failed** (1 ignored bench); `cargo check --features diagnostics`: clean.

---

---

## Entry 5 — Priority 2 Completed: Sparse 256 KiB Slab Snapshot Preimages & Parallel `ask_once_all` (2026-11-29)

- **Root Cause**:
  1. `Shadow::before` previously allocated a full `pooled(self.len)` buffer (`1..174 MiB`) even when only sparse ranges (`4..256 KiB`) were declared via `gpu_writes`. Under `residency::pressured()` (`PRESSURED_SNAPSHOT_BYTES = 32 MiB`), returning >200 MiB/frame to the kernel caused synchronous/faulty `VirtualAlloc` + 2.3M zero-page fault storms (~53 ms/frame in `BR-overnight-03`).
  2. `watch::ask_once` queried non-overlapping write-watched regions sequentially (`ask_ahead` + `ask_rest`), acquiring `Asking::hold_all()` twice.
- **Implementation**:
  - `crates/victory-gpu/src/shadow.rs`: Replaced `Shadow::before: Mutex<Option<Vec<u8>>>` with `SnapshotPreimage`:
    - `Dense(Vec<u8>)` for shadows `<= 256 KiB`.
    - `Sparse(SparseSnapshot)` with VA-aligned `SNAPSHOT_SLAB = 256 KiB` (`4 * PIECE`, strictly below Windows' 508 KiB `VirtualAlloc` cliff) for larger shadows, allocating only slabs intersecting `snapshot_parts`. Because `PIECE` (64 KiB) divides `SNAPSHOT_SLAB`, no compare/land piece ever crosses a slab boundary.
    - Added warm `SLAB_POOL` (up to `64 MiB` under `pressured()`, `0` on `critical_commit()`, `snapshots_kept_bytes().min(256 MiB)` otherwise) with excess slabs retired off the relay wakeup critical path via `release::Batch`.
    - Updated `writing`, `take_snapshots` (`SNAPS`), `find_all` (`find_pieces_segments`), `copy_back_with`, `copy_back_done_into`, `placed_copy`, `relay_merge`, `land_back`, `merge_under_writes`, and `trim_snapshots`.
  - `crates/victory-gpu/src/watch.rs`: Ported `ask_once_all` (`VICTORY_ASK_ONCE_ALL`, default on; adapted from Wtry/trustno1 #1925 via `101Leafy efe9013e`, GPL-3.0) with `1cea0cf4`'s `PROTECTED.any`, `published`, `note_hot`, `ASK_ONCE_KEPT`, and overlap-coalesced runs fanned across `land::each_under`.
- **Verification (`target/sol-work`)**:
  - `shadow::snapshot_slab_tests::sparse_snapshot_differential_oracle_matches_dense_across_ops`: 300 randomized mixed range/sub-range/`placed_copy`/`find_pieces_segments`/`differing`/`piece_slice`/`piece_slice_mut_ptr` operations matched dense byte-for-byte.
  - `shadow::snapshot_slab_tests::sparse_snapshot_reduces_footprint_and_recycles_slabs`: 8 sparse 64 KiB writes across 64 MiB shadow allocated only 8x256 KiB slabs (`2 MiB` vs `64 MiB`) with verified `SLAB_POOL` hit reuse.
  - `bench_sparse_slab_vs_dense_240mb_pressure`: **dense `7.33 ms` (`1920 MiB` alloc) -> sparse slabs `0.85 ms` (`30 MiB` slabs)** (**64x smaller allocation footprint, 8.6x faster**).
  - Full `shadow::*` suite (`45 passed, 0 failed, 5 ignored` in `3.65 s`) + `watch::many_askers_tests::ask_once_all_detects_writes_across_disjoint_ranges` passed.

---

## Dynamic Prioritized Backlog
1. **[Done]** Priority 5: Off-critical-path dead snapshot release (`6853 us -> 5 us` synthetic wake path).
2. **[Done]** Sibling `relay_pc_writes` O(1) index (`1ce4f08d`).
3. **[Done]** Priority 6: `TextureQueue` 285x speedup + `CopiedState` 56.8x speedup + alias-aware `Batch::title_written_at`.
4. **[Done]** Priority 1: `CardRo` lazy read-only VRAM promotion (`80.11x` on 8 MiB RTX 3070 compute reads, coherent write demotion + heap rebind).
5. **[Done]** Priority 2: Sparse `256 KiB` slab `SnapshotPreimage` (64x smaller sparse footprint, <508 KiB VirtualAlloc avoidance) + parallel `ask_once_all` (`efe9013e`).
6. **[In Progress — Step 7]** Priorities 3 & 4 (`VICTORY_CARD_STEPS` default-on audit + `execute_sync_internal` async relay wait `2419fb13` + bounded relay ring check).
7. **[Step 8]** Priority 7 & upstream GPU wins (`VICTORY_AMBIENT_LEAN` `f6e5f7d4`, `75c2076c` indirect bounds, `05d1c564` wave64 fallback, `614607de` `VICTORY_SECTION_MB`, `4ffb47bb` upfront depth twins, `6d800893` section heap) + Timeline/Replay + Locked release & diag builds + push `sol/core-impl`.
