// Convert the active render rectangle, not the full backing allocation.
// The plugin consumes reverse-Z float depth and two-channel float motion.
struct Prepare
{
    Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap;
    Microsoft::WRL::ComPtr<ID3D12RootSignature> root;
    Microsoft::WRL::ComPtr<ID3D12PipelineState> pso;

    bool init(ID3D12Device *device)
    {
        static const char shader[] = R"(
Texture2D<float> depth : register(t0);
Texture2D<float4> motion : register(t1);
RWTexture2D<float> outDepth : register(u0);
RWTexture2D<float2> outMotion : register(u1);
RWTexture2D<float4> result : register(u2);
Texture2D<float4> color : register(t2);
Texture2D<float4> prior : register(t3);
Texture2D<float> priorDepth : register(t4);
cbuffer Mapping : register(b0) {
    uint2 activeSize;
    float2 jitter;
    float2 gameScale;
    float2 jitterDelta;
    float cutoff;
    uint2 priorSize;
    float oldX, oldY;
};
[numthreads(8,8,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w,h;
    result.GetDimensions(w,h);
    if (id.x >= w || id.y >= h) return;
    // The second dispatch reads the cleared warp. An opaque input makes
    // alpha a coverage mask even if the original backbuffer used zero alpha.
    [branch] if(activeSize.x==0) {
        int2 p=int2(id.xy);
        // Mask both silhouettes. One covers the old hand, the other
        // removes its displaced AFW copy when the hand is moving.
        [branch] if(cutoff>0) {
            float2 at=(float2(p)+0.5)*priorSize/float2(w,h)-float2(oldX,oldY);
            int2 q=clamp(int2(at),0,int2(priorSize)-1);
            float z=max(priorDepth.Load(int3(q,0)),depth.Load(int3(p,0)));
            if(z>=cutoff) {
                result[id.xy]=float4(prior.Load(int3(p,0)).rgb,1);
                return;
            }
        }
        float4 pixel=motion.Load(int3(p,0));
        [branch] if(pixel.a < .5) {
            float bestZ=2;
            float3 fill=color.Load(int3(p,0)).rgb;
            // Stereo disocclusions are horizontal. Prefer the farther side
            // of the boundary, keeping the closest donor at similar depth.
            [unroll] for(int side=-1;side<=1;side+=2) {
                [loop] for(int step=1;step<=256;step*=2) {
                    int2 q=p+int2(side*step,0);
                    if(q.x<0 || q.x>=int(w)) break;
                    float4 donor=motion.Load(int3(q,0));
                    if(donor.a<.5) continue;
                    float z=depth.Load(int3(q,0));
                    if(z<bestZ) {bestZ=z;fill=donor.rgb;}
                    break;
                }
            }
            pixel=float4(fill,1);
        }
        result[id.xy]=pixel;
        return;
    }
    result[id.xy]=float4(color.Load(int3(id.xy,0)).rgb,1);
    // Match the unjittered output and CS_Periph's source pixel convention.
    float2 ratio = float2(w,h) / activeSize;
    float2 at = (float2(id.xy)+0.5)/ratio - jitter - 0.5;
    int2 base = int2(floor(at));
    float2 f = frac(at);
    float z[4], weight[4];
    float2 v[4];
    int2 tc[4];
    float nearest = -1;
    uint reference = 0;
    float zmin=1, zmax=0;
    [unroll] for(uint i=0;i<4;i++) {
        int2 off=int2(i&1,i>>1);
        tc[i]=clamp(base+off,0,int2(activeSize)-1);
        float2 k=lerp(1-f,f,float2(off));
        weight[i]=k.x*k.y;
        z[i]=depth.Load(int3(tc[i],0));
        v[i]=motion.Load(int3(tc[i],0)).xy*gameScale + jitterDelta;
        if(!all(isfinite(v[i]))) v[i]=0;
        if(weight[i]>nearest) { nearest=weight[i]; reference=i; }
        zmin=min(zmin,z[i]); zmax=max(zmax,z[i]);
    }
    // Pick the surface that owns this color, rather than dilating a foreground
    // silhouette over the background or interpolating through a depth step.
    [branch] if(zmax-zmin > max(1e-6,zmax*0.02)) {
        float3 target=color.Load(int3(id.xy,0)).rgb;
        float best=1e9;
        [unroll] for(uint j=0;j<4;j++) {
            int2 cp=clamp(int2((float2(tc[j])+0.5+jitter)*ratio),0,int2(w,h)-1);
            float3 diff=abs(color.Load(int3(cp,0)).rgb-target);
            float score=dot(diff,float3(.25,.5,.25))+.025*(1-weight[j]);
            if(weight[j]>0 && score<best) {best=score; reference=j;}
        }
    }
    float refZ=z[reference];
    float2 refV=v[reference];
    float4 total=0;
    [unroll] for(uint n=0;n<4;n++) {
        // Never mix velocities from opposite sides of a moving boundary.
        bool match=abs(z[n]-refZ)<=max(1e-6,refZ*.02) && all(abs(v[n]-refV)<=1.0);
        if(match) total+=float4(z[n],v[n],1)*weight[n];
    }
    float3 guide=total.xyz/max(total.w,1e-6);
    outDepth[id.xy]=guide.x;
    outMotion[id.xy]=clamp(guide.yz*ratio,-65504.0,65504.0);
})";
        D3D12_DESCRIPTOR_RANGE ranges[] = {{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 5, 0, 0, 0},
                                           {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 3, 0, 0, 5}};
        D3D12_ROOT_PARAMETER table{};
        table.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        table.DescriptorTable = {2, ranges};
        D3D12_ROOT_PARAMETER params[2] = {table, {}};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[1].Constants = {0, 0, 13};
        D3D12_ROOT_SIGNATURE_DESC desc{2, params};
        Microsoft::WRL::ComPtr<ID3DBlob> signature, code;
        if (FAILED(D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &signature, nullptr)) ||
            FAILED(device->CreateRootSignature(0, signature->GetBufferPointer(), signature->GetBufferSize(),
                                               IID_PPV_ARGS(&root))) ||
            FAILED(D3DCompile(shader, sizeof(shader) - 1, nullptr, nullptr, nullptr, "main", "cs_5_1", 0, 0, &code,
                              nullptr)))
            return false;
        D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};
        ps.pRootSignature = root.Get();
        ps.CS = {code->GetBufferPointer(), code->GetBufferSize()};
        D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 16,
                                      D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE};
        return SUCCEEDED(device->CreateComputePipelineState(&ps, IID_PPV_ARGS(&pso))) &&
               SUCCEEDED(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)));
    }

    // The VR worker retires the previous command list before reusing the table.
    void record(ID3D12Device *device, List *list, Resource *depth, Resource *motion, DXGI_FORMAT df, DXGI_FORMAT mf,
                Frame &f, UINT rw, UINT rh, Resource *color, DXGI_FORMAT cf, UINT w, UINT h, float jx, float jy,
                float sx, float sy, float dx, float dy, Resource *filled = nullptr,
                Resource *prior = nullptr, Resource *priorDepth = nullptr, DXGI_FORMAT priorFormat = DXGI_FORMAT_R32_FLOAT,
                float cutoff = 0, UINT oldW = 0, UINT oldH = 0, float oldX = 0, float oldY = 0)
    {
        auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
        const auto step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        if (filled)
            cpu.ptr += 8 * step;
        auto srv = [&](Resource *r, DXGI_FORMAT format) {
            D3D12_SHADER_RESOURCE_VIEW_DESC view{};
            view.Format = format;
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            view.Texture2D.MipLevels = 1;
            device->CreateShaderResourceView(r, &view, cpu);
            cpu.ptr += step;
        };
        srv(depth, df);
        srv(motion, mf);
        srv(color, cf);
        srv(prior, cf);
        srv(priorDepth, priorFormat);
        Resource *outputs[] = {f.depth.tex, f.motion.tex, filled ? filled : f.color.tex};
        D3D12_RESOURCE_BARRIER barriers[3]{};
        UINT count = 0;
        for (int i = 0; i < 3; i++)
        {
            if (filled && i < 2)
            {
                D3D12_UNORDERED_ACCESS_VIEW_DESC nullView{};
                nullView.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
                nullView.Format = i == 0 ? DXGI_FORMAT_R32_FLOAT : DXGI_FORMAT_R16G16_FLOAT;
                device->CreateUnorderedAccessView(nullptr, nullptr, &nullView, cpu);
                cpu.ptr += step;
                continue;
            }
            device->CreateUnorderedAccessView(outputs[i], nullptr, nullptr, cpu);
            cpu.ptr += step;
            barriers[count++].Transition = {outputs[i], 0, readState, D3D12_RESOURCE_STATE_UNORDERED_ACCESS};
        }
        list->ResourceBarrier(count, barriers);
        ID3D12DescriptorHeap *heaps[] = {heap.Get()};
        list->SetDescriptorHeaps(1, heaps);
        list->SetComputeRootSignature(root.Get());
        list->SetPipelineState(pso.Get());
        auto gpu = heap->GetGPUDescriptorHandleForHeapStart();
        if (filled)
            gpu.ptr += 8 * step;
        list->SetComputeRootDescriptorTable(0, gpu);
        struct
        {
            UINT rw, rh;
            float jx, jy, sx, sy, dx, dy;
            float cutoff;
            UINT oldW, oldH;
            float oldX, oldY;
        } mapping{rw, rh, jx, jy, sx, sy, dx, dy, cutoff, oldW, oldH, oldX, oldY};
        list->SetComputeRoot32BitConstants(1, 13, &mapping, 0);
        list->Dispatch((w + 7) / 8, (h + 7) / 8, 1);
        for (auto &b : barriers)
            std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
        list->ResourceBarrier(count, barriers);
    }
};
