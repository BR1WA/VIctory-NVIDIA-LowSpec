# Lite GPU test progress

The inherited descriptor test compared 32 bytes at two D3D12 CPU descriptor handles. Drivers own those bytes. The observed mismatch included address-like fields that differed by descriptor heap, so that comparison could fail even when the GPU read the correct view.

This branch ports the upstream GPU readback test. A synthetic shader checks the first and last dword, out-of-bounds zero, and byte length before and after rewriting the view. It also checks that the null view exposes no prior data and retains the per-thread staging slot checks. Both `VICTORY_VIEW_COPY=1` and `VICTORY_VIEW_COPY=0` ran those GPU assertions and passed. The serial GPU suite reported 432 passed, one failed and 35 ignored. This is a test correction with no production renderer changes. [Upstream GPU semantic test](https://github.com/trustno1-coder/VIctory-NVIDIA/commit/bbfaa87dff385b9f772efa835fc6d61b0186d1d1) · [D3D12 descriptors](https://learn.microsoft.com/en-us/windows/win32/direct3d12/descriptors-overview)

The remaining GPU failure, `indirect::tests::host_list_records_held_runs`, originally returned 5 rather than 15 on the hardware harness. A separate probe bypassed Lite's clamp, batching, and merge. Three dispatch records with 2, 3 and 7 groups each produced the expected sum of 12 as individual D3D12 calls. A single multi-record call returned 2 on the hardware adapter with both 12- and 32-byte strides, with and without a count buffer. WARP returned 12 in all cases. [D3D12 indirect command semantics](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect)

The optional indirect-merge path can still share the binding for a run of compute dispatches. It records each dispatch individually at its own argument offset to preserve every record. The original held-run test passed with its expected sum of 15, the serial GPU suite reported 433 passed and 35 ignored, and the Windows release build passed. Title multi-record commands outside the optional merge path still need separate coverage. Lite's bridge logged zero eligible merges at about 4,280 indirect executions per frame, so a gameplay benefit from enabling the merge remains unmeasured.

A follow-up probe logged adapter IDs explicitly. Only the AMD iGPU (`1002:1638`) reproduced the omitted records. The RTX 3070 Laptop (`10de:249d`) and WARP each executed all three records at both strides, with and without a count buffer. The single-record fallback is a compatibility fix for the optional merged-compute path.

The existing bridge cannot identify whether the faces used a truncated shader-visible slot. The face investigation still needs the actual draw's slot index and generation.

## Hardware shader tests on a hybrid GPU

The four inherited shader tests were rerun on each adapter. The default device was the AMD iGPU (`1002:1638`, wave64). Three fixtures requesting `WaveSize(32)` were refused there, and a nested waterfall fixture returned zeros for lanes 8–23. The RTX 3070 Laptop device (`10de:249d`, wave32) passed all four with the existing translator and assertions. The WARP exclusions already specified by the individual tests remain in effect. This isolates the original reports to the selected adapter and leaves the AMD waterfall mismatch unresolved. [D3D12 wave capability fields](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_d3d12_options1)

The shader harness accepts `VICTORY_TEST_HIGH_PERFORMANCE=1` for tests. Set it in the test shell and run the following command from the worktree root. It prints the selected adapter with `--nocapture`. [DXGI adapter ordering](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_6/nf-dxgi1_6-idxgifactory6-enumadapterbygpupreference)

```powershell
$env:VICTORY_TEST_HIGH_PERFORMANCE = '1'
cargo test --locked -p victory-shader --lib -- ds_min_max_f32_order v_permlane16_and_x16_read whole_wave_f64_sum lanes_load_from_the_buffer --test-threads=1 --nocapture
Remove-Item Env:\VICTORY_TEST_HIGH_PERFORMANCE
```
