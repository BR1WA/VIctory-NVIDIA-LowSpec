// Hardware placement break-even probe on RTX 3070 Laptop (GPL-3.0).
// Compares L0 write-back system memory vs L1 VRAM (cached / 10% upload / 100% upload)
// across working sets (256 KiB .. 32 MiB), reuse counts (1..64), and stride patterns,
// using GPU timestamp queries and CPU checksum verification.

#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <d3dcompiler.h>
#include <wrl/client.h>

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

using Microsoft::WRL::ComPtr;

static void check(HRESULT hr, const char* msg) {
    if (FAILED(hr)) {
        std::fprintf(stderr, "FATAL %s: 0x%08lx\n", msg, static_cast<unsigned long>(hr));
        std::exit(1);
    }
}

static ComPtr<ID3D12Resource> make_buffer(
    ID3D12Device* dev, uint64_t bytes, D3D12_HEAP_TYPE heap_type,
    D3D12_RESOURCE_FLAGS flags, D3D12_RESOURCE_STATES state, bool l0_writeback = false)
{
    D3D12_HEAP_PROPERTIES hp{};
    if (l0_writeback) {
        hp.Type = D3D12_HEAP_TYPE_CUSTOM;
        hp.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_WRITE_BACK;
        hp.MemoryPoolPreference = D3D12_MEMORY_POOL_L0;
    } else {
        hp.Type = heap_type;
    }
    D3D12_RESOURCE_DESC rd{};
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Width = bytes;
    rd.Height = 1;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.SampleDesc.Count = 1;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    rd.Flags = flags;
    ComPtr<ID3D12Resource> res;
    check(dev->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd, state, nullptr, IID_PPV_ARGS(&res)), "CreateCommittedResource");
    return res;
}

static D3D12_RESOURCE_BARRIER barrier(ID3D12Resource* res, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b{};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition.pResource = res;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = before;
    b.Transition.StateAfter = after;
    return b;
}

static const char* kShader = R"(
StructuredBuffer<uint> InputBuf : register(t0);
RWStructuredBuffer<uint> OutBuf : register(u0);
cbuffer Params : register(b0) {
    uint WordCount;
    uint Stride;
    uint Passes;
    uint Pad;
};
[numthreads(256, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint total_threads = 65536;
    uint idx = (tid.x * Stride) % WordCount;
    uint acc = 0;
    // Walk fixed number of reads per thread spanning the whole buffer.
    uint reads_per_thread = (WordCount / total_threads);
    if (reads_per_thread == 0) reads_per_thread = 1;
    [loop]
    for (uint i = 0; i < reads_per_thread; ++i) {
        acc += InputBuf[idx];
        idx += total_threads * Stride;
        if (idx >= WordCount) idx %= WordCount;
    }
    if (tid.x < 1024) {
        InterlockedAdd(OutBuf[tid.x & 255], acc);
    } else {
        InterlockedAdd(OutBuf[tid.x & 255], acc);
    }
}
)";

int main() {
    ComPtr<IDXGIFactory6> factory;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "CreateDXGIFactory1");
    ComPtr<IDXGIAdapter1> adapter;
    check(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)), "EnumAdapter");
    DXGI_ADAPTER_DESC1 desc{};
    adapter->GetDesc1(&desc);
    std::printf("Adapter: %ls (VRAM: %llu MiB)\n", desc.Description, static_cast<unsigned long long>(desc.DedicatedVideoMemory >> 20));

    ComPtr<ID3D12Device> dev;
    check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&dev)), "D3D12CreateDevice");

    D3D12_COMMAND_QUEUE_DESC qd{};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> queue;
    check(dev->CreateCommandQueue(&qd, IID_PPV_ARGS(&queue)), "CreateCommandQueue");

    uint64_t freq = 0;
    check(queue->GetTimestampFrequency(&freq), "GetTimestampFrequency");

    ComPtr<ID3D12CommandAllocator> alloc;
    check(dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&alloc)), "CreateCommandAllocator");
    ComPtr<ID3D12GraphicsCommandList> cmd;
    check(dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc.Get(), nullptr, IID_PPV_ARGS(&cmd)), "CreateCommandList");
    cmd->Close();

    ComPtr<ID3D12Fence> fence;
    check(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
    HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);

    D3D12_QUERY_HEAP_DESC qhd{};
    qhd.Type = D3D12_QUERY_HEAP_TYPE_TIMESTAMP;
    qhd.Count = 2;
    ComPtr<ID3D12QueryHeap> qh;
    check(dev->CreateQueryHeap(&qhd, IID_PPV_ARGS(&qh)), "CreateQueryHeap");
    auto ts_readback = make_buffer(dev.Get(), 16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);

    // Root signature: b0 (4 uints), t0 (SRV), u0 (UAV)
    D3D12_ROOT_PARAMETER rp[3]{};
    rp[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    rp[0].Constants.ShaderRegister = 0;
    rp[0].Constants.Num32BitValues = 4;
    rp[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    rp[1].Descriptor.ShaderRegister = 0;
    rp[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
    rp[2].Descriptor.ShaderRegister = 0;
    D3D12_ROOT_SIGNATURE_DESC rsd{3, rp, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
    ComPtr<ID3DBlob> rs_blob, rs_err;
    check(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, &rs_blob, &rs_err), "SerializeRS");
    ComPtr<ID3D12RootSignature> rs;
    check(dev->CreateRootSignature(0, rs_blob->GetBufferPointer(), rs_blob->GetBufferSize(), IID_PPV_ARGS(&rs)), "CreateRS");

    ComPtr<ID3DBlob> cs_blob, cs_err;
    check(D3DCompile(kShader, std::strlen(kShader), nullptr, nullptr, nullptr, "main", "cs_5_0", 0, 0, &cs_blob, &cs_err), "D3DCompile");
    D3D12_COMPUTE_PIPELINE_STATE_DESC pd{};
    pd.pRootSignature = rs.Get();
    pd.CS = {cs_blob->GetBufferPointer(), cs_blob->GetBufferSize()};
    ComPtr<ID3D12PipelineState> pso;
    check(dev->CreateComputePipelineState(&pd, IID_PPV_ARGS(&pso)), "CreatePSO");

    const uint64_t kMaxBytes = 32ULL << 20;
    auto l0_buf = make_buffer(dev.Get(), kMaxBytes, D3D12_HEAP_TYPE_CUSTOM, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON, true);
    auto l1_buf = make_buffer(dev.Get(), kMaxBytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON, false);
    auto out_buf = make_buffer(dev.Get(), 1024, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    auto out_rb = make_buffer(dev.Get(), 1024, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    auto zero_src = make_buffer(dev.Get(), 1024, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);

    uint32_t* l0_ptr = nullptr;
    check(l0_buf->Map(0, nullptr, reinterpret_cast<void**>(&l0_ptr)), "Map L0");
    for (uint64_t i = 0; i < kMaxBytes / 4; ++i) {
        l0_ptr[i] = static_cast<uint32_t>((i * 2654435761ULL) ^ (i >> 8));
    }
    void* z_ptr = nullptr;
    check(zero_src->Map(0, nullptr, &z_ptr), "Map zero");
    std::memset(z_ptr, 0, 1024);

    uint64_t fence_val = 0;
    auto run_and_measure = [&](uint64_t bytes, uint32_t reuse, uint32_t stride, int mode) -> double {
        // mode: 0=L0, 1=L1 cached (0% upload), 2=L1 10% upload, 3=L1 100% upload
        auto exec_one = [&](bool warm_upload) {
            alloc->Reset();
            cmd->Reset(alloc.Get(), pso.Get());
            cmd->SetComputeRootSignature(rs.Get());
            // Zero out_buf first (outside timed window).
            auto b0 = barrier(out_buf.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
            cmd->ResourceBarrier(1, &b0);
            cmd->CopyBufferRegion(out_buf.Get(), 0, zero_src.Get(), 0, 1024);
            auto b1 = barrier(out_buf.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            cmd->ResourceBarrier(1, &b1);

            if (warm_upload) {
                auto bu0 = barrier(l1_buf.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
                cmd->ResourceBarrier(1, &bu0);
                cmd->CopyBufferRegion(l1_buf.Get(), 0, l0_buf.Get(), 0, bytes);
                auto bu1 = barrier(l1_buf.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                cmd->ResourceBarrier(1, &bu1);
            } else {
                cmd->EndQuery(qh.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0);
                if (mode == 2 || mode == 3) {
                    uint64_t copy_bytes = (mode == 2) ? (bytes / 10) : bytes;
                    auto bu0 = barrier(l1_buf.Get(), D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
                    cmd->ResourceBarrier(1, &bu0);
                    cmd->CopyBufferRegion(l1_buf.Get(), 0, l0_buf.Get(), 0, copy_bytes);
                    auto bu1 = barrier(l1_buf.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    cmd->ResourceBarrier(1, &bu1);
                }
                ID3D12Resource* src = (mode == 0) ? l0_buf.Get() : l1_buf.Get();
                uint32_t c[4] = {static_cast<uint32_t>(bytes / 4), stride, reuse, 0};
                cmd->SetComputeRoot32BitConstants(0, 4, c, 0);
                cmd->SetComputeRootShaderResourceView(1, src->GetGPUVirtualAddress());
                cmd->SetComputeRootUnorderedAccessView(2, out_buf->GetGPUVirtualAddress());
                for (uint32_t p = 0; p < reuse; ++p) {
                    cmd->Dispatch(256, 1, 1);
                }
                cmd->EndQuery(qh.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 1);
                cmd->ResolveQueryData(qh.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, ts_readback.Get(), 0);
            }
            if (!warm_upload) {
                auto b2 = barrier(out_buf.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
                cmd->ResourceBarrier(1, &b2);
                cmd->CopyBufferRegion(out_rb.Get(), 0, out_buf.Get(), 0, 1024);
                auto b3 = barrier(out_buf.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                cmd->ResourceBarrier(1, &b3);
            }
            check(cmd->Close(), "Close");
            ID3D12CommandList* lists[] = {cmd.Get()};
            queue->ExecuteCommandLists(1, lists);
            ++fence_val;
            queue->Signal(fence.Get(), fence_val);
            fence->SetEventOnCompletion(fence_val, event);
            WaitForSingleObject(event, INFINITE);
        };
        if (mode == 1) {
            // Leave l1_buf in NON_PIXEL_SHADER_RESOURCE once before timing.
        }
        exec_one(false);
        uint64_t* ts = nullptr;
        D3D12_RANGE rng{0, 16};
        check(ts_readback->Map(0, &rng, reinterpret_cast<void**>(&ts)), "Map ts");
        double ms = static_cast<double>(ts[1] - ts[0]) * 1000.0 / static_cast<double>(freq);
        D3D12_RANGE empty{0, 0};
        ts_readback->Unmap(0, &empty);
        return ms;
    };

    // Initial copy to put l1_buf into NON_PIXEL_SHADER_RESOURCE.
    {
        alloc->Reset();
        cmd->Reset(alloc.Get(), pso.Get());
        cmd->CopyBufferRegion(l1_buf.Get(), 0, l0_buf.Get(), 0, kMaxBytes);
        auto b = barrier(l1_buf.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        cmd->ResourceBarrier(1, &b);
        cmd->Close();
        ID3D12CommandList* lists[] = {cmd.Get()};
        queue->ExecuteCommandLists(1, lists);
        ++fence_val;
        queue->Signal(fence.Get(), fence_val);
        fence->SetEventOnCompletion(fence_val, event);
        WaitForSingleObject(event, INFINITE);
    }

    auto read_checksum = [&]() -> uint64_t {
        uint32_t* p = nullptr;
        D3D12_RANGE r{0, 1024};
        check(out_rb->Map(0, &r, reinterpret_cast<void**>(&p)), "Map rb");
        uint64_t sum = 0;
        for (int i = 0; i < 256; ++i) sum += p[i];
        D3D12_RANGE e{0, 0};
        out_rb->Unmap(0, &e);
        return sum;
    };

    std::printf("\n%-8s %-6s %-6s | %-10s %-10s %-10s %-10s | %-10s\n",
                "SizeMB", "Reuse", "Stride", "L0(ms)", "L1_0%(ms)", "L1_10%(ms)", "L1_100%", "Speedup(0%/100%)");
    std::printf("----------------------------------------------------------------------------------------\n");

    const uint64_t sizes_mb[] = {1, 2, 4, 8, 16, 32};
    const uint32_t reuses[] = {1, 2, 4, 8, 16, 64};
    for (uint32_t stride : {1u, 64u}) {
        for (uint64_t mb : sizes_mb) {
            for (uint32_t reuse : reuses) {
                if (stride == 64 && (reuse != 4 && reuse != 16)) continue;
                uint64_t bytes = mb << 20;
                double vals[4]{};
                uint64_t cks[4]{};
                for (int mode = 0; mode < 4; ++mode) {
                    // Warm + median of 3
                    run_and_measure(bytes, reuse, stride, mode);
                    double samples[3];
                    for (int k = 0; k < 3; ++k) {
                        samples[k] = run_and_measure(bytes, reuse, stride, mode);
                        cks[mode] = read_checksum();
                    }
                    std::sort(samples, samples + 3);
                    vals[mode] = samples[1];
                }
                if (cks[0] != cks[1] || cks[0] != cks[2] || cks[0] != cks[3]) {
                    std::fprintf(stderr, "CHECKSUM MISMATCH at %llu MiB reuse=%u stride=%u!\n",
                                 static_cast<unsigned long long>(mb), reuse, stride);
                    return 2;
                }
                std::printf("%-8llu %-6u %-6u | %8.3f   %8.3f   %8.3f   %8.3f   | %.2fx / %.2fx\n",
                            static_cast<unsigned long long>(mb), reuse, stride,
                            vals[0], vals[1], vals[2], vals[3],
                            vals[0] / vals[1], vals[0] / vals[3]);
            }
        }
    }
    CloseHandle(event);
    return 0;
}
