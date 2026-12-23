// Experimental multi-resolution shader interface. Pixel edges in packed
// storage and in the full camera plane, respectively. The previous map
// must come from the history texture's eye and frame. Reset history on resize.
float remap(float p, float4 a, float4 b) {
    // Extrapolate off-screen motion. Clamping endpoints biases camera turns.
    float2 s = p < a.y ? a.xy : p < a.z ? a.yz : a.zw;
    float2 t = p < a.y ? b.xy : p < a.z ? b.yz : b.zw;
    return t.x + (p-s.x)*(t.y-t.x)/(s.y-s.x);
}

// The four verified probe interfaces leave ud[0] unused. No new root
// parameters. Extents and starts are in four-pixel units, rates in quarters.
// Invalidate history when extent, width, or either rate changes.
float mrAxis(float uv, uint description, uint starts, bool previous, bool toStorage) {
    uint extent = description & 4095u;
    uint width = (description >> 12) & 4095u;
    uint left = (starts >> (previous ? 12 : 0)) & 4095u;
    uint center = 1u + ((description >> 24) & 3u);
    uint outer = 1u + ((description >> 26) & 3u);
    if ((description >> 28) != 0xdu || (starts >> 24) != 0xb3u ||
        left == 0 || width == 0 || left + width >= extent || outer > center ||
        outer == center) return uv;
    float4 a = float4(0,left,left+width,extent);
    float4 b = a * float(outer) + float4(0,0,1,1)*float(width*(center-outer));
    if (toStorage) return remap(uv*a.w,a,b)/b.w;
    return remap(uv*b.w,b,a)/a.w;
}
float2 mrTransform(float2 uv, bool previous, bool toStorage) {
    return float2(mrAxis(uv.x,ud[0].x,ud[0].z,previous,toStorage),
                  mrAxis(uv.y,ud[0].y,ud[0].w,previous,toStorage));
}
float2 mrCameraUV(float2 uv) { return mrTransform(uv,false,false); }
float2 mrStorageUV(float2 uv) { return mrTransform(uv,false,true); }
float2 mrHistoryUV(float2 uv) { return mrTransform(uv,true,false); }
