// Local hair, standard and ray-traced masks. World AABB tests use b129[12], contact rays use b129[22..25].
// Never change the actual light position, its shadow map or the title's buffers.
cbuffer Inputs : register(b0) {
    uint dstIndex : packoffset(c0.x);
    float3 negativeEye : packoffset(c0.y);
    float3 expected : packoffset(c1.x);
    uint shifts : packoffset(c1.w);
};
cbuffer Camera : register(b129, space1) {
    uint4 rows[26];
};
ByteAddressBuffer receiver : register(t128, space1);
ByteAddressBuffer globals : register(t130, space1);

[numthreads(64,1,1)]
void main(uint idx:SV_DispatchThreadID) {
    RWByteAddressBuffer result=ResourceDescriptorHeap[dstIndex];
    uint bias=(shifts>>2u)&12u;
    uint viewBias=(shifts&3u)*4u;
    // Copy b129 into a private CBV, changing only the two verified origins.
    if(idx<25u && idx!=12u) result.Store4(16u*idx,rows[idx]);
    if(idx==25u){
        float3 delta=asfloat(globals.Load3(220u+bias));
        float4 x=asfloat(rows[22]),y=asfloat(rows[23]),z=asfloat(rows[24]);
        float4 origin=asfloat(rows[25]);
        float4 shift=x*delta.x+y*delta.y+z*delta.z;
        float4 candidate=origin+shift;
        // Project the unmodified central depth ray, at 1m and 2m. An eye-relative
        // receiver must land at the image centre at both distances. Reject stale
        // bindings and translations that don't match the real eye displacement.
        float3 centre=asfloat(uint3(receiver.Load(viewBias+24u),receiver.Load(viewBias+36u),receiver.Load(viewBias+48u)));
        float4 ray=x*centre.x+y*centre.y+z*centre.z;
        float2 before=(ray.xy+origin.xy);
        float2 after=(ray.xy+candidate.xy);
        float2 farAfter=ray.xy*2.f+candidate.xy;
        // Positions of lights and receivers are relative to the active eye E.
        // The title subtracts row 12 before testing absolute occluder boxes.
        // In Native this is still -U (centre U), producing world - (E-U).
        // Use the negative eye from this pair only when -U and E-U agree.
        // Never translate an already eye-relative origin or a different pass.
        float3 current=asfloat(rows[12].xyz);
        float3 expectedUnion=negativeEye+delta;
        bool atUnion=all(abs(current-expectedUnion)<0.001f);
        bool atEye=all(abs(current-negativeEye)<0.001f);
        bool sameEye=all(isfinite(delta)) && all(abs(expected-delta)<0.00025f)
            && dot(delta,delta)<0.0225f;
        bool valid=sameEye && isfinite(origin.z) && all(isfinite(candidate))
            && abs(ray.w-1.f)<0.005f && abs(candidate.w)<0.0005f
            && all(abs(candidate.xy)<0.0005f) && abs(shift.z)<0.0001f
            && length(before)>0.001f && length(after)<0.001f && length(farAfter)<0.002f
            && length(after)<0.2f*length(before);
        bool world=sameEye && atUnion && !atEye && rows[12].w==asuint(1.f)
            && all(isfinite(negativeEye)) && all(isfinite(current));
        uint3 usedWorld=world?asuint(negativeEye):rows[12].xyz;
        result.Store4(192u,uint4(usedWorld,rows[12].w));
        uint4 chosen=valid?asuint(candidate):rows[25];
        result.Store4(400u,chosen);
    }
}
