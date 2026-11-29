# Lite offline validation

This branch integrates changes on Lite `b6d7b700994077b74f15c5d953b3ff079b789a13`. The changes below were validated offline. Gameplay validation on the Ryzen 7 5800H, RTX 3070 Laptop 8 GB and 16 GB RAM remains pending.

## Head blend-shape scheduling

The Original and Lite cold Series S bridge captures both translated compute shader `61e54e90adccaf6a` and created its host PSO. The time from first bind to PSO creation was 6.56 s on Original and 56.70 s on Lite. Missing facial surfaces were visible in the Lite capture. The logs establish delayed readiness and leave the fate of that dispatch unresolved. The session markers cover different gameplay and menu intervals, which prevents attributing a session FPS difference to the builds.

The patch schedules this pipeline at creation using Lite's existing priority path for first-scene producers. The targeted regression confirms that the head pipeline receives that policy and an ordinary compute pipeline retains its policy. All eight scheduler tests passed in the local validation worktree on Windows with Rust 1.98.1. The face LDS and foliage investigations remain separate because they require different shader or rendering paths. [Upstream scheduler patch](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/3a9f195b8f10820f336cb6ede29ecc9d4f75f49f)

The next gameplay comparison should use matching route and phase markers, the same application cache state, and the same build-independent title settings. Score the head fix against the Lite control using repeating car and prison-cell views. Record pipeline readiness separately from whether the image is correct.

## Snapshot pool

The submission and relay threads share the host snapshot pool. It maintains capacity order on return, finds the smallest reusable buffer by binary search, and releases the lock before allocating on a miss. The existing count and byte limits and largest-buffer retention rule still apply. The regression compares the new pool with the previous capacity selection and retention rules.

A release-optimized synthetic benchmark on the target host alternated the old and new implementations across nine pairs. Median acquire-and-return time fell from 323.6 ns to 136.4 ns and the total acquired capacity matched in every pair. The benchmark used a single thread and measured pool bookkeeping. It excluded snapshot copies, GPU work, and gameplay. Compare this revision with the head-only revision over the same marked corridor traversal to measure sustained frame timing.

The combined validation used the same Rust sources as this branch. Windows release builds and the offline PowerShell telemetry tests passed. The workspace suite recorded 1,054 passed, six failed and 46 ignored. The six failures reproduced on both Original and the Lite base. The new scheduler and snapshot tests passed.

| Inherited failure | Observed result |
| --- | --- |
| `descriptor::host::tests::views_are_made_beside_the_heap_and_copied_in` | Opaque descriptor bytes differ |
| `indirect::tests::host_list_records_held_runs` | Sum 5, expected 15 |
| `emit::valu_tests::ds_min_max_f32_order_floats_and_return_the_old_value` | Hardware PSO refused |
| `emit::valu_tests::v_permlane16_and_x16_read_the_lanes_their_selectors_pick` | Hardware PSO refused |
| `emit::valu_tests::whole_wave_f64_sum_and_cvt_f32_f64` | Hardware PSO refused |
| `emit::waterfall_tests::lanes_load_from_the_buffer_their_nested_arms_chose` | Hardware output missing lanes 8–23 |

## Texture admission diagnostics

The Lite bridge ended with 14,514 due texture slots while its periodic local-budget check still reported room. The diagnostics build counts three reasons directly at the two host-memory admission decisions. It uses the existing texture meter cadence and records rejected checks only. Ordinary releases compile out the counters.

```powershell
cargo build --locked --profile diag -p victory --features diagnostics
cargo test --locked -p victory-gpu --features diagnostics residency::tests -- --test-threads=1
```

Search the runtime log for `texture upload admission checks denied`. Match those timestamps to texture queue age, OS commit headroom, and DXGI shared usage. `pass_shared` counts rejections at the critical shared threshold. `staging_shared` counts blocked staging-growth checks at the earlier pressure threshold. `*_commit` counts failures of the stage's commit reserve. `*_cooldown` counts checks rejected during an allocation cooldown. These counts are per check, so an upload may contribute more than one staging denial. The counters cover these two guards and their first rejection reason. The existing texture telemetry covers local-budget rejections and unmapped data.

Use this build for a separate diagnostic run with matching phase markers. Use the normal release arms for scored frame-time comparisons. The optimized diagnostics build and the default `cargo check` passed. All five residency tests passed with diagnostics enabled. The new regression covers per-stage and per-reason counts and draining between reporting intervals. Gameplay validation of the new log line remains pending.
