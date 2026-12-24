// Test scene for the multi-resolution raster path. Coordinates are pixel edges.
// Each axis stores the start/end of the full density strip in linear and
// packed pixels. The two outer strips can be different sizes.
cbuffer Map : register(b0) {
    float4 linearX, linearY, packedX, packedY;
    float4 oldX, oldY, oldPackedX, oldPackedY;
    uint4 ud[1];
    float4 scene; // edge, inverted depth, motion xy
};
Texture2D<float4> atlas : register(t0);

// MR_MAPPING
struct Vertex { float4 pos : SV_Position; float2 linearPixel : TEXCOORD0; nointerpolation float red : TEXCOORD1; };
Vertex surface_vertex(uint id : SV_VertexID) {
    Vertex v;
    bool right = id >= 6;
    uint corner = id % 6;
    float2 uv = float2(corner==1 || corner==4 || corner==5, corner==2 || corner==3 || corner==5);
    float x = lerp(right ? scene.x : 0.0, right ? linearX.w : scene.x, uv.x);
    v.linearPixel = float2(x,uv.y*linearY.w);
    v.pos = float4(v.linearPixel / float2(linearX.w,linearY.w)*float2(2,-2)+float2(-1,1),scene.y,1);
    v.red = right ? 0.9 : 0.05;
    return v;
}

// Model a moving vertical surface. The pixel shader reconstructs the
// unwarped screen position, as required by deferred decals and light rays.
float4 raster(Vertex v) : SV_Target {
    float2 p = mrCameraUV(v.pos.xy/float2(packedX.w,packedY.w))*float2(linearX.w,linearY.w);
    // Inject the known motion in pixels via the independent reference
    // map. Avoid feeding roundoff from the normalized camera UV check
    // into the separate history UV check. Both tolerances stay unchanged.
    precise float2 refPixel = float2(remap(v.pos.x,packedX,linearX),
                                     remap(v.pos.y,packedY,linearY));
    precise float2 prev = refPixel + scene.zw;
    precise float2 old = float2(remap(prev.x,oldX,oldPackedX), remap(prev.y,oldY,oldPackedY));
    float red = v.red;
    // Detect a mismatch between hardware interpolation and the inverse
    // projection on either axis, including the four corner tiles.
    float depth = any(abs(p-v.linearPixel)>0.01) ? -1.0 : v.pos.z;
    return float4(red,depth,old-v.pos.xy);
}

struct Guides { float4 color : SV_Target0; float depth : SV_Target1; float2 mv : SV_Target2; };
Guides resolve(Vertex v) {
    float2 uv = mrStorageUV(v.pos.xy/float2(linearX.w,linearY.w))*float2(packedX.w,packedY.w);
    // One surface sample for color, depth and both motion components.
    int2 pixel = int2(uv);
    float4 s = atlas.Load(int3(pixel,0));
    float2 q = float2(pixel)+0.5;
    float2 old = q+s.zw;
    precise float2 prev = mrHistoryUV(old/float2(oldPackedX.w,oldPackedY.w))*float2(oldX.w,oldY.w);
    float2 at = float2(remap(q.x,packedX,linearX),remap(q.y,packedY,linearY));
    Guides o;
    o.color = float4(s.x,0,0,1);
    o.depth = s.y;
    o.mv = prev-at;
    if (any(abs(o.mv-scene.zw)>0.002))
        o.depth = -2.0 - max(abs(o.mv.x-scene.z),abs(o.mv.y-scene.w));
    if (abs(v.pos.x-scene.x)>2 && ((s.x>0.5)!=(v.pos.x>=scene.x)))
        o.depth = -3.0;
    return o;
}
