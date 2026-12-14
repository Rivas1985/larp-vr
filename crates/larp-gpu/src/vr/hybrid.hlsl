// Independent depth compositor for Kestrel-style hybrid stereo.
// Draw the new view over the last real opposite eye. Only the closest
// source survives at collisions. No motion-vector history is required.
cbuffer Params:register(b0) {
    uint width,height; float shift,nearZ;
    float farZ,inverted; float2 jitter;
    float4 prevRight,prevUp,prevBack; // older camera rows in current space
    float2 extent; float hasCamera,withFG;
    float2 activeSize,oldJitter;
    float2 flowScale; float hasFlow,jittered;
};
Texture2D<float4> latest:register(t0);
Texture2D<float4> prior:register(t1);
Texture2D<float> depth:register(t2);
Texture2D<float> priorDepth:register(t3);
Texture2D<float4> velocity:register(t4);
RWTexture2D<uint> winner:register(u0);
RWTexture2D<float4> outputColor:register(u1);
RWTexture2D<float> currentZ:register(u2);
RWTexture2D<float> otherZ:register(u3);
SamplerState linearClamp:register(s0);
float invZ(float d) {
    return saturate(inverted>0 ? d : 1-d*(1-nearZ/farZ));
}
[numthreads(8,8,1)]
void ClearMap(uint3 tid:SV_DispatchThreadID) {
    if(tid.x>=width || tid.y>=height)return;
    winner[tid.xy]=0;
    if(withFG>0) outputColor[tid.xy]=0; // full resolution zero velocity for DLSS optical flow
}
[numthreads(8,8,1)]
void Project(uint3 tid:SV_DispatchThreadID) {
    if(tid.x>=width || tid.y>=height)return;
    float2 uv=(float2(tid.xy)+0.5)/float2(width,height);
    int2 at=clamp(int2(uv*activeSize-jitter),0,int2(activeSize)-1);
    float z=invZ(depth.Load(int3(at,0)));
    // Reconstruct a continuous surface at output resolution. Refuse to
    // interpolate through a silhouette or across unused texture padding.
    uint dw,dh;
    depth.GetDimensions(dw,dh);
    float2 sampleAt=clamp(uv*activeSize-jitter,0.5,activeSize-0.5);
    float filtered=invZ(depth.SampleLevel(linearClamp,sampleAt/float2(dw,dh),0));
    if(abs(filtered-z)<max(0.00001,0.025*z)) z=filtered;
    if(withFG>0) currentZ[tid.xy]=z;
    float dest=tid.x+shift*z;
    int x=int(floor(dest+0.5));
    if(x<0 || x>=int(width))return;
    // 18 depth bits, 14 source coordinate bits. Zero denotes no coverage.
    uint key=((1u+uint(z*262142.0))<<14)|tid.x;
    InterlockedMax(winner[uint2(x,tid.y)],key);
}
float errorRGB(float3 a,float3 b) {
    float3 d=abs(a-b);
    return max(d.x,max(d.y,d.z));
}

// Depth alone can place a stationary edge at a different column every
// other frame. Reproject the real destination eye to the current pose.
// Accept a small horizontal disparity correction only if both sides of
// the edge match in reverse and the same surface is visible in both eyes.
float4 stableEdge(float2 uv,float2 src,float z,float4 fresh) {
    if(hasCamera==0 || z<=0 || abs(shift*z)<2) return fresh;
    float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
    float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
    float3 moved=dir+float3(prevRight.w,prevUp.w,prevBack.w)*(z/nearZ);
    if(-moved.z<0.75 || -moved.z>1.25) return fresh;
    float2 old=0.5+float2(0.5,-0.5)/extent*moved.xy/(-moved.z);
    if(any(old<=0)||any(old>=1)) return fresh;
    int2 p=clamp(int2(old*activeSize-oldJitter),0,int2(activeSize)-1);
    float rz=invZ(priorDepth.Load(int3(p,0)));
    if(abs(rz*(-moved.z)-z)>0.04*z) return fresh;
    float4 refColor=prior.SampleLevel(linearClamp,old,0);
    float delta=errorRGB(refColor.rgb,fresh.rgb);
    [branch] if(delta>0.025) {
        // Backward motion already includes the alternating camera offset.
        // Remove the expected camera motion by comparing against old,
        // then look up current color with the remaining horizontal error.
        // Confirm correspondence in BOTH directions before moving an edge.
        [branch] if(hasFlow>0) {
            int2 at=clamp(int2(src*activeSize-jitter),0,int2(activeSize)-1);
            float2 flow=velocity.Load(int3(at,0)).xy*flowScale;
            flow+=(oldJitter-jitter)*jittered;
            float2 matchUV=src+flow/activeSize;
            float2 residual=(matchUV-old)*float2(width,height);
            float2 donor=src-float2(residual.x/width,0);
            if(all(isfinite(residual)) && abs(residual.y)<1.5 &&
               abs(residual.x)<=min(32.0,0.4*abs(shift*z)) &&
               all(matchUV>0) && all(matchUV<1) && donor.x>0 && donor.x<1) {
                int2 other=clamp(int2(donor*activeSize-jitter),0,int2(activeSize)-1);
                float donorZ=invZ(depth.Load(int3(other,0)));
                float2 diff=(velocity.Load(int3(other,0)).xy-velocity.Load(int3(at,0)).xy)*flowScale;
                float4 corrected=latest.SampleLevel(linearClamp,donor,0);
                float3 check=prior.SampleLevel(linearClamp,matchUV,0).rgb;
                float err=max(errorRGB(corrected.rgb,refColor.rgb),errorRGB(check,fresh.rgb));
                if(abs(donorZ-z)<0.04*z && all(abs(diff)<1.5) && err<min(0.10,delta*0.5))
                    return corrected;
            }
        }
        float2 dx=float2(clamp(abs(shift*z)*0.25,2.0,6.0)/width,0);
        float limit=min(0.085,delta*0.35);
        [unroll] for(int side=-1;side<=1;side+=2) {
            float3 a=latest.SampleLevel(linearClamp,src+side*dx,0).rgb;
            float3 b=prior.SampleLevel(linearClamp,old-side*dx,0).rgb;
            if(max(errorRGB(a,refColor.rgb),errorRGB(b,fresh.rgb))<limit)
                return refColor;
        }
    }
    return fresh;
}
[numthreads(8,8,1)]
void Resolve(uint3 tid:SV_DispatchThreadID) {
    if(tid.x>=width || tid.y>=height)return;
    float2 size=float2(width,height);
    float2 uv=(float2(tid.xy)+0.5)/size;
    uint key=winner[tid.xy];
    if(key!=0) {
        float z=((key>>14)-1u)/262142.0;
        float x=(float)(key&16383u);
        // Subpixel inverse shift within the winning source footprint.
        float sub=clamp(tid.x-x-shift*z,-0.5,0.5);
        float2 src=float2((x+sub+0.5)/size.x,uv.y);
        outputColor[tid.xy]=stableEdge(uv,src,z,latest.SampleLevel(linearClamp,src,0));
        if(withFG>0) otherZ[tid.xy]=z;
    } else {
        // A sloped surface expands in the opposing view. Bridge short gaps
        // only between adjacent source samples on the same surface.
        uint l=0,r=0;
        int dl=0,dr=0;
        [unroll] for(int i=1;i<=4;i++) {
            if(l==0 && int(tid.x)>=i) { l=winner[uint2(tid.x-i,tid.y)]; dl=i; }
            if(r==0 && tid.x+i<width) { r=winner[uint2(tid.x+i,tid.y)]; dr=i; }
        }
        if(l!=0 && r!=0 && dl+dr<=5) {
            float zl=((l>>14)-1u)/262142.0;
            float zr=((r>>14)-1u)/262142.0;
            int stepX=int(r&16383u)-int(l&16383u);
            if(stepX>0 && stepX<=2 && abs(zl-zr)<=max(0.00001,0.06*min(zl,zr))) {
                float t=float(dl)/float(dl+dr);
                float x=lerp(float(l&16383u),float(r&16383u),t);
                outputColor[tid.xy]=latest.SampleLevel(linearClamp,float2((x+0.5)/size.x,uv.y),0);
                if(withFG>0) otherZ[tid.xy]=lerp(zl,zr,t);
                return;
            }
        }
        // Reorient the previous real eye and compensate its translation
        // using the old depth to fill a hole in the projection.
        float2 old=uv;
        if(hasCamera>0) {
            float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
            float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
            float3 offset=float3(prevRight.w,prevUp.w,prevBack.w);
            float2 scale=float2(0.5,-0.5)/extent;
            float2 turn=0.5+scale*dir.xy/max(0.1,-dir.z);
            float rz=invZ(priorDepth.Load(int3(clamp(int2(turn*activeSize-oldJitter),0,int2(activeSize)-1),0)));
            float3 moved=dir+offset*rz/nearZ;
            old=0.5+scale*moved.xy/max(0.1,-moved.z);
            if(any(old<0)||any(old>1))old=uv;
        }
        outputColor[tid.xy]=prior.SampleLevel(linearClamp,old,0);
        if(withFG>0) otherZ[tid.xy]=invZ(priorDepth.Load(int3(clamp(int2(old*activeSize-oldJitter),0,int2(activeSize)-1),0)));
    }
}
