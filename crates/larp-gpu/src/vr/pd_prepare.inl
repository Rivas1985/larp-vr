// Convert the active render rectangle, not the full backing allocation.
// The plugin consumes reverse-Z float depth and two-channel float motion.
struct Prepare
{
    Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap;
    Microsoft::WRL::ComPtr<ID3D12RootSignature> root;
    Microsoft::WRL::ComPtr<ID3D12PipelineState> pso;

    bool init(ID3D12Device *device)
    {
        static const char shaderPart1[] = R"(
Texture2D<float> depth : register(t0);
Texture2D<float4> motion : register(t1);
RWTexture2D<float> outDepth : register(u0);
RWTexture2D<float2> outMotion : register(u1);
RWTexture2D<float4> result : register(u2);
Texture2D<float4> color : register(t2);
Texture2D<float4> prior : register(t3);
Texture2D<float> priorDepth : register(t4);
Texture2D<float> srcDepth : register(t5);
SamplerState linearClamp : register(s0);
cbuffer Mapping : register(b0) {
    uint2 activeSize;
    float2 jitter;
    float2 gameScale;
    float2 jitterDelta;
    float cutoff;
    uint2 priorSize;
    float oldX, oldY;
    float3 _pad;
    float4 prevRight, prevUp, prevBack;
    float2 extent;
    float shift, nearZ;
    float reflMode;
};
float errorRGB(float3 a, float3 b) {
    float3 d = abs(a - b);
    return max(d.x, max(d.y, d.z));
}
float patchError(float2 a, float2 b, float w, float h) {
    float2 px = float2(2.0 / w, 0), py = float2(0, 1.0 / h);
    float e = errorRGB(color.SampleLevel(linearClamp, a, 0).rgb, prior.SampleLevel(linearClamp, b, 0).rgb);
    e = max(e, errorRGB(color.SampleLevel(linearClamp, a - px, 0).rgb, prior.SampleLevel(linearClamp, b - px, 0).rgb));
    e = max(e, errorRGB(color.SampleLevel(linearClamp, a + px, 0).rgb, prior.SampleLevel(linearClamp, b + px, 0).rgb));
    e = max(e, errorRGB(color.SampleLevel(linearClamp, a - py, 0).rgb, prior.SampleLevel(linearClamp, b - py, 0).rgb));
    e = max(e, errorRGB(color.SampleLevel(linearClamp, a + py, 0).rgb, prior.SampleLevel(linearClamp, b + py, 0).rgb));
    return e;
}
float patchErrorMotion(float2 a, float2 b, float w, float h) {
    float2 px = float2(2.0 / w, 0), py = float2(0, 1.0 / h);
    float e = errorRGB(motion.SampleLevel(linearClamp, a, 0).rgb, prior.SampleLevel(linearClamp, b, 0).rgb);
    e = max(e, errorRGB(motion.SampleLevel(linearClamp, a - px, 0).rgb, prior.SampleLevel(linearClamp, b - px, 0).rgb));
    e = max(e, errorRGB(motion.SampleLevel(linearClamp, a + px, 0).rgb, prior.SampleLevel(linearClamp, b + px, 0).rgb));
    e = max(e, errorRGB(motion.SampleLevel(linearClamp, a - py, 0).rgb, prior.SampleLevel(linearClamp, b - py, 0).rgb));
    e = max(e, errorRGB(motion.SampleLevel(linearClamp, a + py, 0).rgb, prior.SampleLevel(linearClamp, b + py, 0).rgb));
    return e;
}
float4 viewDependentAFW(float2 uv, float2 old, float z, float4 fresh, uint w, uint h) {
    float d = shift * z;
    float freshErr = patchErrorMotion(uv, old, float(w), float(h));
    bool debugView = reflMode > 1.5;
    if (freshErr < 0.04) return fresh;
    float best = freshErr;
    float2 bestSrc = uv;
    bool matched = false;
    [unroll] for (int i = 0; i < 5; i++) {
        float t = i * 0.2;
        float2 cand = uv - float2(d * t / float(w), 0);
        if (cand.x <= 0 || cand.x >= 1) continue;
        int2 cp = clamp(int2(cand * float2(w, h)), int2(0, 0), int2(w - 1, h - 1));
        if (abs(srcDepth.Load(int3(cp, 0)) - z) > 0.04 * z) continue;
        float e = patchError(cand, old, float(w), float(h));
        if (e < best) { best = e; bestSrc = cand; matched = true; }
    }
    if (matched && best < min(0.08, freshErr * 0.5)) {
        float4 c = color.SampleLevel(linearClamp, bestSrc, 0);
        if (debugView) c.rgb = lerp(c.rgb, float3(1, 0, 1), 0.6);
        return float4(c.rgb, 1);
    }
    if (debugView) return float4(lerp(fresh.rgb, float3(0, 1, 1), 0.5), 1);
    return fresh;
}
)";
        static const char shaderPart2[] = R"(
[numthreads(8,8,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w,h;
    result.GetDimensions(w,h);
    if (id.x >= w || id.y >= h) return;
    // The second dispatch reads the cleared warp. An opaque input makes
    // alpha a coverage mask even if the original backbuffer used zero alpha.
    [branch] if(activeSize.x==0) {
        static const int2 RING16[16] = {
            int2(-2,0), int2(2,0), int2(0,-2), int2(0,2),
            int2(-2,-2), int2(2,-2), int2(-2,2), int2(2,2),
            int2(-5,0), int2(5,0), int2(0,-5), int2(0,5),
            int2(-4,-4), int2(4,-4), int2(-4,4), int2(4,4)
        };
        int2 p=int2(id.xy);
        // Mask both silhouettes with a 16-tap 8 px dilation (2 px inner + 5 px mid +
        // 8 px outer) so close-up arms, fine arm hair, and fast-moving hands/weapons
        // stay 100% verbatim from the real eye without clipping protruding hair strands.
        [branch] if(cutoff>0) {
            static const int2 CUT16[16] = {
                int2(-2,0), int2(2,0), int2(0,-2), int2(0,2),
                int2(-5,0), int2(5,0), int2(0,-5), int2(0,5),
                int2(-4,-4), int2(4,-4), int2(-4,4), int2(4,4),
                int2(-8,0), int2(8,0), int2(0,-8), int2(0,8)
            };
            float2 at=(float2(p)+0.5)*priorSize/float2(w,h)-float2(oldX,oldY);
            int2 q=clamp(int2(at),0,int2(priorSize)-1);
            float z=max(priorDepth.Load(int3(q,0)),depth.Load(int3(p,0)));
            [unroll] for(int k=0;k<16;k++) {
                int2 pq=clamp(q+CUT16[k],0,int2(priorSize)-1);
                int2 dq=clamp(p+CUT16[k],0,int2(w-1,h-1));
                z=max(z,max(priorDepth.Load(int3(pq,0)),depth.Load(int3(dq,0))));
            }
            if(z>=cutoff) {
                // Rotation-only reprojection keeps bypassed vehicle cockpit / near hands
                // aligned with live head turns while letting DLSS-FG interpolate smoothly.
                float2 uv = (float2(p) + 0.5) / float2(w, h);
                float2 old = uv;
                if (extent.x > 0) {
                    float3 v = float3((uv * 2 - 1) * float2(extent.x, -extent.y), -1);
                    float3 dir = float3(dot(prevRight.xyz, v), dot(prevUp.xyz, v), dot(prevBack.xyz, v));
                    if (-dir.z >= 0.5) {
                        float2 proj = 0.5 + float2(0.5, -0.5) / extent * dir.xy / (-dir.z);
                        if (all(proj >= 0) && all(proj <= 1)) old = proj;
                    }
                }
                result[id.xy]=float4(prior.SampleLevel(linearClamp, old, 0).rgb,1);
                return;
            }
        }
        float4 pixel=motion.Load(int3(p,0));
        [branch] if(pixel.a < 0.99) {
            static const int STEPS[24] = {1,2,3,4,6,8,12,16,20,24,32,40,48,64,80,96,128,160,192,256,320,384,448,512};
            float bestZ=2;
            int2 bestQ=p;
            int bestSide=1;
            int bestStep=512;
            bool found=false;
            // Stereo disocclusions are horizontal. Find the exact boundary on each side,
            // step 2-6 px inward to clear anti-aliased/DLSS fringe, and pick the farther
            // (smaller reverse-Z) background side.
            [unroll] for(int side=-1;side<=1;side+=2) {
                [loop] for(int si=0;si<24;si++) {
                    int step=STEPS[si];
                    int2 q=p+int2(side*step,0);
                    if(q.x<0 || q.x>=int(w)) break;
                    float4 donor=motion.Load(int3(q,0));
                    if(donor.a<0.95) continue;
                    float sideZ=depth.Load(int3(q,0));
                    int2 sideQ=q;
                    [unroll] for(int m=2;m<=6;m+=2) {
                        int2 mq=p+int2(side*(step+m),0);
                        if(mq.x>=0 && mq.x<int(w)) {
                            float4 md=motion.Load(int3(mq,0));
                            float mz=depth.Load(int3(mq,0));
                            if(md.a>=0.95 && mz<=sideZ*1.01+1e-6) {
                                sideZ=mz;
                                sideQ=mq;
                            }
                        }
                    }
                    if(sideZ<bestZ) {bestZ=sideZ;bestQ=sideQ;bestSide=side;bestStep=step;found=true;}
                    break;
                }
            }
            // Vertical fallback for thin/diagonal vehicle & close-object edges (A-pillars,
            // windshield trim, steering wheel rims).
            if(!found || bestStep>4) {
                static const int VSTEPS[8] = {1,2,4,8,16,32,48,64};
                float vBestZ=found ? bestZ : 2;
                int2 vBestQ=bestQ;
                int vBestStep=512;
                bool vFound=false;
                [unroll] for(int vside=-1;vside<=1;vside+=2) {
                    [loop] for(int vi=0;vi<8;vi++) {
                        int vs=VSTEPS[vi];
                        int2 vq=p+int2(0,vside*vs);
                        if(vq.y<0 || vq.y>=int(h)) break;
                        float4 vd=motion.Load(int3(vq,0));
                        if(vd.a<0.95) continue;
                        float vz=depth.Load(int3(vq,0));
                        if(!found || (vs*2<bestStep && vz<=vBestZ*1.03+1e-6) || vz<vBestZ*0.98) {
                            if(!vFound || vz<vBestZ || (abs(vz-vBestZ)<=max(1e-6,vBestZ*0.02) && vs<vBestStep)) {
                                vBestZ=vz; vBestQ=vq; vBestStep=vs; vFound=true;
                            }
                        }
                        break;
                    }
                }
                if(vFound) { bestZ=vBestZ; bestQ=vBestQ; found=true; }
            }
            float3 fill=color.Load(int3(p,0)).rgb;
            if(found) {
                // Edge-preserving despike + bilateral 3-tap vertical blend (dy = -1, 0, +1):
                // removes isolated 1-px edge speckles while preserving crisp horizontal
                // structure (brick mortar, trim, horizon lines) that continues inward.
                float3 c0=motion.Load(int3(bestQ,0)).rgb;
                float zTol=max(1e-6,bestZ*0.03);
                int2 vqU=clamp(bestQ+int2(0,-1),0,int2(w-1,h-1));
                int2 vqD=clamp(bestQ+int2(0, 1),0,int2(w-1,h-1));
                int2 hqI=clamp(bestQ+int2(bestSide*2,0),0,int2(w-1,h-1));
                int2 hqI2=clamp(bestQ+int2(bestSide*4,0),0,int2(w-1,h-1));
                float4 vdU=motion.Load(int3(vqU,0));
                float4 vdD=motion.Load(int3(vqD,0));
                float4 hdI=motion.Load(int3(hqI,0));
                float4 hdI2=motion.Load(int3(hqI2,0));
                bool okU=vdU.a>=0.95 && abs(depth.Load(int3(vqU,0))-bestZ)<=zTol;
                bool okD=vdD.a>=0.95 && abs(depth.Load(int3(vqD,0))-bestZ)<=zTol;
                bool okH=hdI.a>=0.95 && abs(depth.Load(int3(hqI,0))-bestZ)<=zTol;
                bool okH2=hdI2.a>=0.95 && abs(depth.Load(int3(hqI2,0))-bestZ)<=zTol;
                if(okH && okH2) {
                    float3 d12=hdI.rgb-hdI2.rgb, dCH=c0-hdI.rgb;
                    if(dot(d12,d12)<0.008 && dot(dCH,dCH)>0.006) c0=hdI.rgb;
                }
                if(okU && okD) {
                    float3 vAvg=0.5*(vdU.rgb+vdD.rgb);
                    float3 dUD=vdU.rgb-vdD.rgb;
                    float3 dC=c0-vAvg;
                    float3 dH=okH ? (c0-hdI.rgb) : float3(0,0,0);
                    if(dot(dC,dC)>max(0.015,dot(dUD,dUD)*4.0) && (!okH || dot(dH,dH)>0.015)) {
                        c0=vAvg;
                    }
                }
                float3 acc=c0*2.0;
                float wsum=2.0;
                if(okU) { float3 d=vdU.rgb-c0; float cw=exp(-dot(d,d)*120.0); acc+=vdU.rgb*cw; wsum+=cw; }
                if(okD) { float3 d=vdD.rgb-c0; float cw=exp(-dot(d,d)*120.0); acc+=vdD.rgb*cw; wsum+=cw; }
                fill=acc/wsum;
                // Prefer the real previous frame of this target eye (camera-reprojected to the
                // current head pose at `bestZ`) when its 16-tap 2-ring depth strictly confirms
                // unoccluded background (rejecting moving foreground silhouettes & DLSS halos).
                [branch] if(priorSize.x>0 && priorSize.y>0) {
                    float2 uv=(float2(p)+0.5)/float2(w,h);
                    float2 old=uv;
                    float zScale=1.0;
                    if(extent.x>0 && nearZ>0) {
                        float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
                        float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
                        float3 moved=dir+float3(prevRight.w,prevUp.w,prevBack.w)*(bestZ/nearZ);
                        if(-moved.z>=0.75 && -moved.z<=1.25) {
                            float2 proj=0.5+float2(0.5,-0.5)/extent*moved.xy/(-moved.z);
                            if(all(proj>0) && all(proj<1)) { old=proj; zScale=-moved.z; }
                        }
                    }
                    float2 pat=old*float2(priorSize)-float2(oldX,oldY);
                    int2 pq0=clamp(int2(pat),0,int2(priorSize)-1);
                    float pMaxZ=priorDepth.Load(int3(pq0,0));
                    [unroll] for(int k=0;k<16;k++) {
                        int2 pq=clamp(pq0+RING16[k],0,int2(priorSize)-1);
                        pMaxZ=max(pMaxZ,priorDepth.Load(int3(pq,0)));
                    }
                    float pZ=pMaxZ*zScale;
                    if(pZ<=bestZ*1.02+1e-5 && pZ>=bestZ*0.90) {
                        fill=prior.SampleLevel(linearClamp,old,0).rgb;
                    }
                }
            }
            // Keep closer foreground edges blended; replace partial-alpha background borders.
            float pz=depth.Load(int3(p,0));
            if(pixel.a<0.5 || (found && pz<=bestZ*1.03+1e-5)) {
                pixel=float4(fill,1);
            } else {
                pixel=float4(lerp(fill,pixel.rgb,pixel.a),1);
            }
        } else {
            // Despike 1-2px AA/DLSS fringe on smooth background hole borders.
            int pDir=0;
            [unroll] for(int s=-1;s<=1;s+=2) {
                int2 n1=clamp(p+int2(s,0),0,int2(w-1,h-1));
                int2 n2=clamp(p+int2(s*2,0),0,int2(w-1,h-1));
                if(motion.Load(int3(n1,0)).a<0.5 || motion.Load(int3(n2,0)).a<0.5) pDir=-s;
            }
            if(pDir!=0) {
                int2 q0=clamp(p+int2(pDir*1,0),0,int2(w-1,h-1));
                int2 q1=clamp(p+int2(pDir*2,0),0,int2(w-1,h-1));
                int2 q2=clamp(p+int2(pDir*4,0),0,int2(w-1,h-1));
                float pz=depth.Load(int3(p,0));
                float z0=depth.Load(int3(q0,0)), z1=depth.Load(int3(q1,0)), z2=depth.Load(int3(q2,0));
                float4 c0b=motion.Load(int3(q0,0)), c1=motion.Load(int3(q1,0)), c2=motion.Load(int3(q2,0));
                float zt=max(1e-6,pz*0.04);
                if(c0b.a>=0.95 && c1.a>=0.95 && c2.a>=0.95 && abs(z0-pz)<=zt && abs(z1-pz)<=zt && abs(z2-pz)<=zt) {
                    float3 dc=pixel.rgb-c0b.rgb, d01=c1.rgb-c0b.rgb, d12=c2.rgb-c1.rgb;
                    if(dot(d01,d01)<0.008 && dot(d12,d12)<0.008 && dot(dc,dc)>0.04) {
                        pixel=float4(c0b.rgb,1);
                    }
                }
            }
            if (reflMode > 0.5 && priorSize.x > 0 && priorSize.y > 0 && extent.x > 0 && nearZ > 0) {
            float z = depth.Load(int3(p, 0));
            if (z > 0 && abs(shift * z) >= 2.0) {
                float2 uv = (float2(p) + 0.5) / float2(w, h);
                float3 v = float3((uv * 2 - 1) * float2(extent.x, -extent.y), -1);
                float3 dir = float3(dot(prevRight.xyz, v), dot(prevUp.xyz, v), dot(prevBack.xyz, v));
                float3 moved = dir + float3(prevRight.w, prevUp.w, prevBack.w) * (z / nearZ);
                float2 old = float2(-1, -1);
                bool validOld = false;
                // First try world-stationary reprojection (buildings, puddles, parked mirrors).
                if (-moved.z >= 0.75 && -moved.z <= 1.25) {
                    float2 candOld = 0.5 + float2(0.5, -0.5) / extent * moved.xy / (-moved.z);
                    if (all(candOld > 0) && all(candOld < 1)) {
                        int2 pq = clamp(int2(candOld * float2(priorSize) - float2(oldX, oldY)), int2(0, 0), int2(priorSize) - 1);
                        float rz = priorDepth.Load(int3(pq, 0));
                        if (abs(rz * (-moved.z) - z) <= 0.06 * z) {
                            old = candOld;
                            validOld = true;
                        }
                    }
                }
                // Fallback to rotation-only reprojection for moving vehicle mirrors & windshields.
                if (!validOld && -dir.z >= 0.75 && -dir.z <= 1.25) {
                    float2 candRot = 0.5 + float2(0.5, -0.5) / extent * dir.xy / (-dir.z);
                    if (all(candRot > 0) && all(candRot < 1)) {
                        int2 pq = clamp(int2(candRot * float2(priorSize) - float2(oldX, oldY)), int2(0, 0), int2(priorSize) - 1);
                        float rz = priorDepth.Load(int3(pq, 0));
                        if (abs(rz - z) <= 0.06 * z) {
                            old = candRot;
                            validOld = true;
                        }
                    }
                }
                if (validOld) {
                    float4 refColor = prior.SampleLevel(linearClamp, old, 0);
                    if (errorRGB(refColor.rgb, pixel.rgb) > 0.05) {
                        pixel = viewDependentAFW(uv, old, z, pixel, w, h);
                    }
                }
            }
            }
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
        D3D12_DESCRIPTOR_RANGE ranges[] = {{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 6, 0, 0, 0},
                                           {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 3, 0, 0, 6}};
        D3D12_ROOT_PARAMETER table{};
        table.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        table.DescriptorTable = {2, ranges};
        D3D12_ROOT_PARAMETER params[2] = {table, {}};
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[1].Constants = {0, 0, 33};
        D3D12_STATIC_SAMPLER_DESC sampler{};
        sampler.Filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR;
        sampler.AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sampler.AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sampler.ShaderRegister = 0;
        sampler.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        D3D12_ROOT_SIGNATURE_DESC desc{2, params, 1, &sampler};
        Microsoft::WRL::ComPtr<ID3DBlob> signature, code;
        const std::string shader = std::string(shaderPart1) + shaderPart2;
        if (FAILED(D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &signature, nullptr)) ||
            FAILED(device->CreateRootSignature(0, signature->GetBufferPointer(), signature->GetBufferSize(),
                                               IID_PPV_ARGS(&root))) ||
            FAILED(D3DCompile(shader.data(), shader.size(), nullptr, nullptr, nullptr, "main", "cs_5_1", 0, 0, &code,
                              nullptr)))
            return false;
        D3D12_COMPUTE_PIPELINE_STATE_DESC ps{};
        ps.pRootSignature = root.Get();
        ps.CS = {code->GetBufferPointer(), code->GetBufferSize()};
        D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 18,
                                      D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE};
        return SUCCEEDED(device->CreateComputePipelineState(&ps, IID_PPV_ARGS(&pso))) &&
               SUCCEEDED(device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)));
    }

    // The VR worker retires the previous command list before reusing the table.
    void record(ID3D12Device *device, List *list, Resource *depth, Resource *motion, DXGI_FORMAT df, DXGI_FORMAT mf,
                Frame &f, UINT rw, UINT rh, Resource *color, DXGI_FORMAT cf, UINT w, UINT h, float jx, float jy,
                float sx, float sy, float dx, float dy, Resource *filled = nullptr,
                Resource *prior = nullptr, Resource *priorDepth = nullptr, DXGI_FORMAT priorFormat = DXGI_FORMAT_R32_FLOAT,
                float cutoff = 0, UINT oldW = 0, UINT oldH = 0, float oldX = 0, float oldY = 0,
                const float *reflParams = nullptr)
    {
        auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
        const auto step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        if (filled)
            cpu.ptr += 9 * step;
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
        srv(filled ? f.depth.tex : depth, filled ? DXGI_FORMAT_R32_FLOAT : df);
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
            gpu.ptr += 9 * step;
        list->SetComputeRootDescriptorTable(0, gpu);
        struct
        {
            UINT rw, rh;
            float jx, jy, sx, sy, dx, dy;
            float cutoff;
            UINT oldW, oldH;
            float oldX, oldY;
            float pad[3];
            float refl[17];
        } mapping{rw, rh, jx, jy, sx, sy, dx, dy, cutoff, oldW, oldH, oldX, oldY, {}, {}};
        static_assert(sizeof(mapping) == 33 * sizeof(UINT));
        if (reflParams)
            memcpy(mapping.refl, reflParams, sizeof(mapping.refl));
        list->SetComputeRoot32BitConstants(1, 33, &mapping, 0);
        list->Dispatch((w + 7) / 8, (h + 7) / 8, 1);
        for (auto &b : barriers)
            std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
        list->ResourceBarrier(count, barriers);
    }
};
