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
// `jittered` carries two values: the motion-vector jitter flag and the cockpit cutoff.
// A negative value, -(packed + 0.5), also asks ClearMap for camera motion vectors.
bool cameraVectors() { return jittered<0; }
float packedFlags() { return jittered<0 ? -jittered-0.5 : jittered; }
float jitFlag() { return fmod(packedFlags(),2.0); }
float nearCutoff() { return floor(fmod(packedFlags(),1e6)*0.5)*1e-5; }
uint debugMode() { return uint(floor(fmod(packedFlags(),4e6)*1e-6)); }
float settleWeight() { uint m=uint(floor(packedFlags()/4e6)); return m==0 ? 0.0 : (m==1 ? 0.3 : (m==2 ? 0.5 : 0.7)); }
static bool gPriorFill=false;
float4 tint(float4 c,float3 t) { return debugMode()==2 ? float4(lerp(c.rgb,t,0.6),c.a) : c; }
float invZ(float d) {
    return saturate(inverted>0 ? d : 1-d*(1-nearZ/farZ));
}
[numthreads(8,8,1)]
void ClearMap(uint3 tid:SV_DispatchThreadID) {
    if(tid.x>=width || tid.y>=height)return;
    winner[tid.xy]=0;
    // ClearMap writes the DLSS-G velocity texture through this slot: zero (optical flow only),
    // or the head/camera motion of each pixel back to this eye's previous frame, in output
    // pixels, from the newest view's depth. Far scenery (trees against the sky) has almost no
    // disparity, so one field serves both eyes there.
    float2 mv=0;
    [branch] if(withFG>0 && cameraVectors() && hasCamera>0) {
        float2 uv=(float2(tid.xy)+0.5)/float2(width,height);
        int2 at=clamp(int2(uv*activeSize-jitter),0,int2(activeSize)-1);
        float z=invZ(depth.Load(int3(at,0)));
        float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
        float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
        float3 moved=dir+float3(prevRight.w,prevUp.w,prevBack.w)*(z/nearZ);
        if(-moved.z>0.05) {
            float2 old=0.5+float2(0.5,-0.5)/extent*moved.xy/(-moved.z);
            mv=(old-uv)*float2(width,height);
        }
    }
    if(withFG>0) outputColor[tid.xy]=float4(mv,0,0);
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
    else {
        // A silhouette crosses this pixel's 2x2 depth texels. The depth buffer is coarser than
        // the upscaled color, so the nearest texel often belongs to the other side: the edge of
        // a baluster, branch or wire then moved with the background (or the reverse) and split
        // off as a flickering fringe. Give the pixel the depth of the texel whose color it
        // resembles most, so edge pixels move with the surface they show.
        float3 c=latest.Load(int3(tid.xy,0)).rgb;
        int2 b=int2(floor(sampleAt-0.5));
        float bestErr=1e9;
        [unroll] for(int k=0;k<4;k++) {
            int2 t=clamp(b+int2(k&1,k>>1),0,int2(activeSize)-1);
            float2 tuv=(float2(t)+0.5+jitter)/activeSize;
            float3 d3=latest.SampleLevel(linearClamp,tuv,0).rgb-c;
            float e=dot(d3,d3);
            if(e<bestErr) { bestErr=e; z=invZ(depth.Load(int3(t,0))); }
        }
    }
    if(withFG>0) currentZ[tid.xy]=z;
    float dest=tid.x+shift*z;
    int x=int(floor(dest+0.5));
    if(x>=0 && x<int(width)) {
        // 18 depth bits, 14 source coordinate bits. Zero denotes no coverage.
        uint key=((1u+uint(z*262142.0))<<14)|tid.x;
        InterlockedMax(winner[uint2(x,tid.y)],key);
    }
    // Bridge 1-7 px point-splat cracks on continuous sloped surfaces (roads, walls,
    // car hoods, close arms/weapons) without ever stretching across a silhouette cliff.
    if(tid.x+1<width) {
        float2 uvN=(float2(tid.x+1,tid.y)+0.5)/float2(width,height);
        int2 atN=clamp(int2(uvN*activeSize-jitter),0,int2(activeSize)-1);
        float zN=invZ(depth.Load(int3(atN,0)));
        if(abs(zN-z)<=max(0.00001,0.03*max(z,zN))) {
            int xN=int(floor(float(tid.x+1)+shift*zN+0.5));
            int dx=xN-x;
            int adx=abs(dx);
            if(adx>1 && adx<=8) {
                int stepDir=(dx>0) ? 1 : -1;
                [unroll] for(int s=1;s<8;s++) {
                    if(s>=adx) break;
                    int bx=x+stepDir*s;
                    if(bx<0 || bx>=int(width)) continue;
                    float t=float(s)/float(adx);
                    float bz=lerp(z,zN,t);
                    uint bSrc=(t<0.5) ? tid.x : (tid.x+1u);
                    uint bKey=((1u+uint(bz*262142.0))<<14)|bSrc;
                    InterlockedMax(winner[uint2(bx,tid.y)],bKey);
                }
            }
        }
    }
}
float errorRGB(float3 a,float3 b) {
    float3 d=abs(a-b);
    return max(d.x,max(d.y,d.z));
}

float readSrcZ(int2 sp) {
    float2 uv=(float2(clamp(sp,int2(0,0),int2(width-1,height-1)))+0.5)/float2(width,height);
    int2 at=clamp(int2(uv*activeSize-jitter),0,int2(activeSize)-1);
    return invZ(depth.Load(int3(at,0)));
}

// Worst per-channel error of a small cross patch: latest around `a`, prior around `b`.
float patchError(float2 a,float2 b) {
    float2 px=float2(2.0/width,0), py=float2(0,1.0/height);
    float e=errorRGB(latest.SampleLevel(linearClamp,a,0).rgb,prior.SampleLevel(linearClamp,b,0).rgb);
    e=max(e,errorRGB(latest.SampleLevel(linearClamp,a-px,0).rgb,prior.SampleLevel(linearClamp,b-px,0).rgb));
    e=max(e,errorRGB(latest.SampleLevel(linearClamp,a+px,0).rgb,prior.SampleLevel(linearClamp,b+px,0).rgb));
    e=max(e,errorRGB(latest.SampleLevel(linearClamp,a-py,0).rgb,prior.SampleLevel(linearClamp,b-py,0).rgb));
    e=max(e,errorRGB(latest.SampleLevel(linearClamp,a+py,0).rgb,prior.SampleLevel(linearClamp,b+py,0).rgb));
    return e;
}

// See stableEdge. `old` is where this eye's last real view saw the surface point.
float4 viewDependent(float2 uv,float2 old,float z,float4 fresh) {
    float d=shift*z; // full surface disparity in output pixels
    float2 freshSrc=uv-float2(d/width,0);
    float freshErr=patchError(freshSrc,old);
    bool debugView=hasCamera>2.5;
    if(freshErr<0.04) return fresh;
    float best=freshErr;
    float2 bestSrc=freshSrc;
    [unroll] for(int i=0;i<5;i++) {
        float t=i*0.2; // 0 = reflected scene far away, 0.8 = close behind the surface
        float2 cand=uv-float2(d*t/width,0);
        if(cand.x<=0 || cand.x>=1) continue;
        // Stay on the same reflective surface: never pull color from another object.
        if(abs(readSrcZ(int2(cand*float2(width,height)))-z)>0.04*z) continue;
        float e=patchError(cand,old);
        if(e<best) { best=e; bestSrc=cand; }
    }
    // Only a clear match: a far better fit than the surface shift, and close to
    // what this eye really saw. Anything else keeps the normal projection.
    if(best<min(0.08,freshErr*0.5)) {
        float4 c=latest.SampleLevel(linearClamp,bestSrc,0);
        // Debug: magenta = view-dependent shift applied here.
        if(debugView) c.rgb=lerp(c.rgb,float3(1,0,1),0.6);
        return c;
    }
    // Debug: cyan = this eye disagrees with its own last view but no shift matched.
    if(debugView) return float4(lerp(fresh.rgb,float3(0,1,1),0.5),fresh.a);
    return fresh;
}

// Depth alone can place a stationary edge at a different column every
// other frame. Reproject the real destination eye to the current pose.
// Accept a small horizontal disparity correction only if both sides of
// the edge match in reverse and the same surface is visible in both eyes.
// The stale eye alternates every frame between its real image and this reconstruction, so any
// difference between them (edge position from the coarser depth, guessed strips beside close
// objects) flickers at half the frame rate as a halo. Pull the reconstruction toward this eye's
// own last real view of the same surface, as TAA does across frames: reprojected with the camera
// motion, accepted only when its depth is this surface, and clamped to the colors around the
// source pixel so moving objects cannot leave trails.
float4 settle(float2 uv,float z,float2 src,float4 col,bool clampToSource) {
    float w=settleWeight();
    if(w<=0 || hasCamera==0 || z<=0) return col;
    float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
    float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
    float3 moved=dir+float3(prevRight.w,prevUp.w,prevBack.w)*(z/nearZ);
    if(-moved.z<0.5) return col;
    float2 old=0.5+float2(0.5,-0.5)/extent*moved.xy/(-moved.z);
    if(any(old<=0)||any(old>=1)) return col;
    int2 p=clamp(int2(old*activeSize-oldJitter),0,int2(activeSize)-1);
    float rz=invZ(priorDepth.Load(int3(p,0)));
    if(abs(rz*(-moved.z)-z)>0.05*z) return col;
    float3 ref=prior.SampleLevel(linearClamp,old,0).rgb;
    if(clampToSource) {
        int2 sp=int2(src*float2(width,height));
        float3 lo=col.rgb, hi=col.rgb;
        [unroll] for(int k=0;k<9;k++) {
            float3 c=latest.Load(int3(clamp(sp+int2(k%3-1,k/3-1),int2(0,0),int2(width-1,height-1)),0)).rgb;
            lo=min(lo,c); hi=max(hi,c);
        }
        ref=clamp(ref,lo,hi);
    }
    return float4(lerp(col.rgb,ref,w),col.a);
}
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
            flow+=(oldJitter-jitter)*jitFlag();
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
        // Mirrors, reflections and specular highlights are view-dependent: in the
        // other eye they sit at the disparity of the reflected scene (a far street
        // seen in a mirror has almost none), not at the surface's. Shifting them by
        // the surface depth puts this eye's copy ~surface-disparity off, and since
        // the eyes swap roles every frame the reflection jumps sideways and back.
        // Search shifts from none to the surface's for the one whose current color
        // matches this eye's own last real view on the same surface.
        [branch] if(hasCamera>1.5 && delta>0.04) {
            return viewDependent(uv,old,z,fresh);
        }
    }
    return fresh;
}

bool isBgFringe(int2 sp, float z) {
    // Only the side that opens into a hole. A pixel at x lands at x + shift*z, so a closer
    // neighbour on the side of sign(shift) moves away from this background pixel and leaves a
    // disocclusion between them: there the background's AA/DLSS fringe would be stretched into
    // the hole. A closer neighbour on the other side moves over this pixel and keeps covering
    // its fringe. Testing both sides replaced valid background with a filled outline on the
    // covering side too (the red ring around poles, balusters and leaves in the Debug view),
    // which wobbled as a halo.
    int dir=shift>=0 ? 1 : -1;
    [unroll] for(int o=1;o<=3;o++) {
        if(readSrcZ(sp+int2(dir*o,0))>z*1.08+1e-5) return true;
    }
    return false;
}

float4 fillDisocclusion(uint3 tid, float2 uv, float2 size, bool skipBridge) {
    if(!skipBridge) {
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
                float4 c=latest.SampleLevel(linearClamp,float2((x+0.5)/size.x,uv.y),0);
                if(withFG>0) otherZ[tid.xy]=lerp(zl,zr,t);
                return c;
            }
        }
    }

    // Horizontal boundary search on `winner` (out to 512 px for wide close-object holes at 4K):
    // find the farther (smaller reverse-Z) background side, then step 2-6 px inward and reject
    // any candidate near a foreground depth cliff in `latest` so AA/DLSS fringe never bleeds in.
    static const int STEPS[24] = {1,2,3,4,6,8,12,16,20,24,32,40,48,64,80,96,128,160,192,256,320,384,448,512};
    float bestZ=2.0;
    float nearSideZ=0;
    int2 bestSrc=int2(tid.xy);
    int bestSide=1;
    bool found=false;
    [unroll] for(int side=-1;side<=1;side+=2) {
        [loop] for(int si=0;si<24;si++) {
            int step=STEPS[si];
            int qx=int(tid.x)+side*step;
            if(qx<0 || qx>=int(width)) break;
            uint qk=winner[uint2(qx,tid.y)];
            if(qk==0) continue;
            float sideZ=((qk>>14)-1u)/262142.0;
            int2 sideSrc=int2(int(qk&16383u),int(tid.y));
            // Skip silhouette-border pixels that carry foreground AA/DLSS fringe.
            if(isBgFringe(sideSrc, sideZ)) continue;
            [unroll] for(int m=2;m<=6;m+=2) {
                int mx=int(tid.x)+side*(step+m);
                if(mx>=0 && mx<int(width)) {
                    uint mk=winner[uint2(mx,tid.y)];
                    if(mk!=0) {
                        float mz=((mk>>14)-1u)/262142.0;
                        int2 mSrc=int2(int(mk&16383u),int(tid.y));
                        if(!isBgFringe(mSrc, mz) && mz<=sideZ*1.03+1e-5) {
                            sideZ=mz;
                            sideSrc=mSrc;
                        }
                    }
                }
            }
            nearSideZ=max(nearSideZ,sideZ);
            if(sideZ<bestZ) { bestZ=sideZ; bestSrc=sideSrc; bestSide=side; found=true; }
            break;
        }
    }
    // Vertical fallback when a disocclusion reaches the screen edge horizontally.
    if(!found) {
        static const int VSTEPS[8] = {4,8,12,16,24,32,48,64};
        [unroll] for(int vs=-1;vs<=1;vs+=2) {
            [loop] for(int vi=0;vi<8;vi++) {
                int qy=int(tid.y)+vs*VSTEPS[vi];
                if(qy<0 || qy>=int(height)) break;
                uint qk=winner[uint2(tid.x,qy)];
                if(qk==0) continue;
                float vz=((qk>>14)-1u)/262142.0;
                if(vz<bestZ) {
                    bestZ=vz;
                    bestSrc=int2(int(qk&16383u),qy);
                    bestSide=1;
                    found=true;
                }
                break;
            }
        }
    }

    // Reorient the previous real eye and compensate its translation using old depth.
    float2 old=uv;
    if(hasCamera>0) {
        float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
        float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
        float3 offset=float3(prevRight.w,prevUp.w,prevBack.w);
        float2 scale=float2(0.5,-0.5)/extent;
        float2 turn=0.5+scale*dir.xy/max(0.1,-dir.z);
        float rz=found ? bestZ : invZ(priorDepth.Load(int3(clamp(int2(turn*activeSize-oldJitter),0,int2(activeSize)-1),0)));
        float3 moved=dir+offset*rz/nearZ;
        old=0.5+scale*moved.xy/max(0.1,-moved.z);
        if(any(old<0)||any(old>1))old=uv;
    }

    // The strip a closer object hides from the newest eye is what this eye saw in its own last
    // real frame (`prior`). The background there is often not at the side donor's depth (a
    // railing behind a hand, the floor behind a baluster), so take `prior`'s own depth at the
    // reprojected spot and reproject once more with it. Accept it if it is clearly behind the
    // object that opened the hole. If that object (a moving hand) covered the spot in `prior`,
    // look sideways in `prior` for the nearest background instead of stretching the newest view:
    // the stretched strip is what flickered as a halo next to hands and balusters.
    if(found && hasCamera>0) {
        float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
        float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
        float3 offset=float3(prevRight.w,prevUp.w,prevBack.w);
        float2 scale=float2(0.5,-0.5)/extent;
        float behind=nearSideZ>bestZ*1.1 ? nearSideZ*0.8 : bestZ*1.06+1e-5;
        float2 pick=float2(-1,-1);
        float pickZ=0;
        [loop] for(int k=0;k<7;k++) {
            float step=k==0 ? 0.0 : (k<3 ? 6.0 : (k<5 ? 16.0 : 32.0));
            float2 at=old+float2(((k&1)==1 ? step : -step)*float(bestSide)/width,0);
            int2 pq=clamp(int2(at*activeSize-oldJitter),0,int2(activeSize)-1);
            float pz=invZ(priorDepth.Load(int3(pq,0)));
            if(all(at>0) && all(at<1) && pz>0 && pz<=behind) { pick=at; pickZ=pz; break; }
        }
        [branch] if(pick.x>=0) {
            // Refine with `prior`'s own depth once (the donor's depth placed it only roughly).
            float3 moved2=dir+offset*pickZ/nearZ;
            float2 at2=0.5+scale*moved2.xy/max(0.1,-moved2.z);
            int2 pq2=clamp(int2(at2*activeSize-oldJitter),0,int2(activeSize)-1);
            float pz2=invZ(priorDepth.Load(int3(pq2,0)));
            if(pick.x==old.x && all(at2>0) && all(at2<1) && pz2>0 && pz2<=behind && abs(pz2-pickZ)<=0.1*pickZ) { pick=at2; pickZ=pz2; }
            if(withFG>0) otherZ[tid.xy]=pickZ;
            gPriorFill=true;
            return prior.SampleLevel(linearClamp,pick,0);
        }
    } else if(!found) {
        if(withFG>0) otherZ[tid.xy]=invZ(priorDepth.Load(int3(clamp(int2(old*activeSize-oldJitter),0,int2(activeSize)-1),0)));
        gPriorFill=true;
        return prior.SampleLevel(linearClamp,old,0);
    }

    // Fallback when neither eye saw this spot (a moving hand covered it in `prior` too): the
    // content is unknown either way. A one-column stretch drew sharp streaks that differed from
    // the real frame every other frame; a soft, depth-gated average of the background beside the
    // hole (3 columns deep, +-6 rows) is far less visible when it alternates with the real image.
    float3 acc=0;
    float wsum=0;
    float zTol=max(1e-6,bestZ*0.04);
    [unroll] for(int cx=0;cx<3;cx++) {
        [unroll] for(int ry=-6;ry<=6;ry+=2) {
            int2 q=clamp(bestSrc+int2(bestSide*cx*3,ry),int2(0,0),int2(width-1,height-1));
            if(abs(readSrcZ(q)-bestZ)>zTol) continue;
            float wt=1.0/(1.0+abs(float(ry))*0.25+float(cx)*0.5);
            acc+=latest.Load(int3(q,0)).rgb*wt;
            wsum+=wt;
        }
    }
    if(wsum<=0) { acc=latest.Load(int3(clamp(bestSrc,int2(0,0),int2(width-1,height-1)),0)).rgb; wsum=1; }
    if(withFG>0) otherZ[tid.xy]=bestZ;
    return float4(acc/wsum,1.0);
}

[numthreads(8,8,1)]
void Resolve(uint3 tid:SV_DispatchThreadID) {
    if(tid.x>=width || tid.y>=height)return;
    float2 size=float2(width,height);
    float2 uv=(float2(tid.xy)+0.5)/size;
    // Vehicle cockpit closer than the bypass distance (dashboard, pillars, rear-view and side
    // mirrors): this eye's own last real view, turned with the head (rotation only), as in
    // PureDark AFW. Projecting the other eye moves a mirror's contents by the mirror surface's
    // disparity, so they jumped sideways and back every frame; the eye's own copy does not.
    [branch] if(debugMode()==1) {
        outputColor[tid.xy]=latest.Load(int3(tid.xy,0));
        if(withFG>0) otherZ[tid.xy]=readSrcZ(int2(tid.xy));
        return;
    }
    float cutoffZ=nearCutoff();
    [branch] if(cutoffZ>0 && hasCamera>0) {
        float2 old=uv;
        float3 v=float3((uv*2-1)*float2(extent.x,-extent.y),-1);
        float3 dir=float3(dot(prevRight.xyz,v),dot(prevUp.xyz,v),dot(prevBack.xyz,v));
        if(-dir.z>=0.5) {
            float2 proj=0.5+float2(0.5,-0.5)/extent*dir.xy/(-dir.z);
            if(all(proj>=0) && all(proj<=1)) old=proj;
        }
        static const int2 CUT16[16]={
            int2(-2,0),int2(2,0),int2(0,-2),int2(0,2),
            int2(-5,0),int2(5,0),int2(0,-5),int2(0,5),
            int2(-4,-4),int2(4,-4),int2(-4,4),int2(4,4),
            int2(-8,0),int2(8,0),int2(0,-8),int2(0,8)
        };
        int2 q=clamp(int2(old*activeSize-oldJitter),0,int2(activeSize)-1);
        float zNear=invZ(priorDepth.Load(int3(q,0)));
        [unroll] for(int k=0;k<16;k++) {
            int2 pq=clamp(q+CUT16[k],0,int2(activeSize)-1);
            zNear=max(zNear,invZ(priorDepth.Load(int3(pq,0))));
        }
        if(zNear>=cutoffZ) {
            outputColor[tid.xy]=tint(float4(prior.SampleLevel(linearClamp,old,0).rgb,1),float3(1,1,0));
            if(withFG>0) otherZ[tid.xy]=zNear;
            return;
        }
    }
    // Far scenery (trees, palms, wires and poles against the sky) moves less than a few pixels
    // between the eyes. The depth buffer is coarser than the upscaled color, so a 1-px wire or a
    // leaf edge mixes its own depth with the sky's: point-splatting then shifted neighbouring
    // pixels of one wire by different whole pixels, breaking it into dashes and leaving a
    // flickering fringe around foliage. Where the nearest depth around this pixel shifts by under
    // 2.5 px, sample the newest view backwards with that one shift: thin detail moves together.
    {
        float zMax=0;
        [unroll] for(int oy=-2;oy<=2;oy+=2) {
            [unroll] for(int ox=-3;ox<=3;ox+=3) {
                zMax=max(zMax,readSrcZ(int2(tid.xy)+int2(ox,oy)));
            }
        }
        float d=shift*zMax;
        // What projects onto this pixel must be far too: a hand or rail closer by lands here
        // from elsewhere in the newest view, and this path drew the scenery behind over it.
        uint kNear=winner[tid.xy];
        float zHere=kNear!=0 ? ((kNear>>14)-1u)/262142.0 : 0.0;
        [branch] if(abs(d)<2.5 && abs(shift*zHere)<2.5) {
            // zMax is the nearest depth around here, so sky or water beside a trunk, pole or
            // branch was moved with that object's shift and jumped up to 2.5 px against the real
            // frame every other frame: a shimmering band around distant objects. Look up the
            // depth at the source this shift reaches and shift by that instead (one fixed-point
            // step), so each surface keeps its own shift; +-1 texel keeps 1-px wires intact.
            int sx0=int(floor(float(tid.x)+0.5-d));
            float zs=max(readSrcZ(int2(sx0,int(tid.y))),max(readSrcZ(int2(sx0-1,int(tid.y))),readSrcZ(int2(sx0+1,int(tid.y)))));
            float d1=shift*zs;
            float2 fsrc=float2((float(tid.x)+0.5-d1)/size.x,uv.y);
            outputColor[tid.xy]=tint(settle(uv,zs,fsrc,latest.SampleLevel(linearClamp,fsrc,0),true),float3(0,1,0));
            if(withFG>0) otherZ[tid.xy]=zs;
            return;
        }
    }
    // fillDisocclusion is large; it is called from one place only, so the driver compiles one
    // copy (two inlined copies made CreateComputePipelineState run out of memory).
    uint key=winner[tid.xy];
    bool fringe=false;
    [branch] if(key!=0) {
        float z=((key>>14)-1u)/262142.0;
        int sx=int(key&16383u);
        int2 sp=int2(sx,int(tid.y));
        // If this winning background pixel sits within 3 px of a closer foreground
        // silhouette cliff in `latest`, skip its AA/DLSS fringe by filling like a hole.
        fringe=isBgFringe(sp, z);
        [branch] if(!fringe) {
            // Subpixel inverse shift within the winning source footprint; never bilinearly
            // filter across a depth discontinuity (prevents detached 1-px ghost hairlines).
            float sub=clamp(tid.x-float(sx)-shift*z,-0.5,0.5);
            int nDir=(sub<0) ? -1 : 1;
            float nz=readSrcZ(sp+int2(nDir,0));
            if(abs(nz-z)>max(1e-5,0.04*z)) sub=0.0;
            float2 src=float2((float(sx)+sub+0.5)/size.x,uv.y);
            float4 sampleCol=(sub==0.0) ? latest.Load(int3(sp,0)) : latest.SampleLevel(linearClamp,src,0);
            outputColor[tid.xy]=settle(uv,z,src,stableEdge(uv,src,z,sampleCol),true);
            if(withFG>0) otherZ[tid.xy]=z;
            return;
        }
    }
    float4 filled=fillDisocclusion(tid,uv,size,fringe);
    float3 t=fringe ? (gPriorFill ? float3(1,0,1) : float3(1,0,0)) : (gPriorFill ? float3(0,1,1) : float3(0,0,1));
    outputColor[tid.xy]=tint(filled,t);
}
