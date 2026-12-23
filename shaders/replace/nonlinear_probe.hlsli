// Nonlinear deferred probe projection. Input and output pixels remain in
// the game's linear screen coordinates. Only the probe grid is compressed.
// The derivative tapers continuously from 1 to 1/2 over 12% of each axis.
uint2 project_probe_cell(uint2 pix, float2 size, float2 gaze, float guard)
{
    float2 center = size * gaze;
    float2 delta = float2(pix) + 0.5f - center;
    float2 edge = size * guard;
    float2 d = max(abs(delta) - edge, 0.0f);
    float2 ramp = 0.12f * size;
    float2 t = min(d, ramp);
    float2 removed = 0.25f * t * t / ramp + 0.5f * (d - t);
    return uint2(float2(pix) + 0.5f - sign(delta) * removed);
}

// One live sample per cell within a wave. Crossing a wave boundary may
// increase the sample count but cannot create holes or depend on lane order.
uint probe_owner(uint2 pix, float2 size, float2 gaze, float guard,
                 float z, float3 normal, float roughness, uint material, bool exclude)
{
    uint lane = WaveGetLaneIndex();
    uint2 cell = project_probe_cell(pix, size, gaze, guard);
    uint matches = WaveMatch(cell.x | (cell.y << 16u)).x;
    float2 uv = (float2(pix) + 0.5f) / size;
    bool eligible = !exclude && any(abs(uv - gaze) > guard)
        && roughness >= 0.35f && z > 0.0f && isfinite(z);
    uint mask = matches & WaveActiveBallot(eligible).x;
    uint owner = firstbitlow(eligible ? mask : (1u << lane));
    uint2 origin = WaveReadLaneAt(pix, owner);
    float z0 = WaveReadLaneAt(z, owner);
    float3 n0 = WaveReadLaneAt(normal, owner);
    float r0 = WaveReadLaneAt(roughness, owner);
    uint m0 = WaveReadLaneAt(material, owner);
    bool smooth = all(abs(int2(pix) - int2(origin)) <= 1)
        && abs(z - z0) < z * 0.003f && dot(normal, n0) > 0.992f
        && abs(roughness - r0) < 0.03f && material == m0;
    return smooth ? owner : lane;
}
