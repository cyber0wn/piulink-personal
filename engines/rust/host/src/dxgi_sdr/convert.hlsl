// Desktop texture to the two 4:2:0 render-target planes. A viewport
// covers the fitted image. The sampler clamps all chroma taps to that image.
Texture2D<float4> desktop : register(t0);
SamplerState bilinear : register(s0);
cbuffer Conversion : register(b0) {
    float4 y_coeff, u_coeff, v_coeff, ranges;
    float2 sample_offset;
    uint rotation;
    float white_scale;
    uint use_pq;
    uint ten_bit;
    uint plane_height;
    uint pixel_shift;
    float4 fit;
};
struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float4 upper : TEXCOORD1;
    float4 lower : TEXCOORD2;
};
Vertex main_vs(uint id : SV_VertexID) {
    Vertex v;
    float2 uv = id == 0 ? float2(0,1) : (id == 1 ? float2(0,-1) : float2(2,1));
    v.position = float4(2*uv.x-1, 1-2*uv.y, 0, 1);
    if (rotation==1) uv=float2(1-uv.y,uv.x);
    else if (rotation==2) uv=1-uv;
    else if (rotation==3) uv=float2(uv.y,1-uv.x);
    float2 step=(rotation & 1) ? sample_offset.yx : sample_offset;
    v.uv=uv;
    float3 x=uv.x+float3(0.5,-0.5,-1.5)*step.x;
    v.upper=float4(x,uv.y-0.5*step.y);
    v.lower=float4(x,uv.y+0.5*step.y);
    return v;
}
float3 encode_rgb(float3 rgb) {
    if (use_pq) {
        const float3x3 to2020 = {
            0.627402, 0.329292, 0.043306,
            0.069095, 0.919544, 0.011360,
            0.016394, 0.088028, 0.895578
        };
        // scRGB uses 80 nits per unit. Convert primaries before clipping.
        float3 nits = mul(to2020, rgb) * 80.0;
        float3 p = pow(saturate(nits / 10000.0), 2610.0/16384.0);
        return pow((3424.0/4096.0 + (2413.0/128.0)*p) /
                   (1.0 + (2392.0/128.0)*p), 2523.0/32.0);
    }
    if (white_scale == 0) return saturate(rgb); // WGC BGRA is already encoded SDR.
    float3 x=saturate(rgb*white_scale);
    return x < 0.0031308 ? 12.92*x : 1.13005*sqrt(x-0.00228)-0.13448*x+0.005719;
}
float pack_plane(float v) {
    // Quantize once at the negotiated depth, then left-align the code in P010.
    if (ten_bit) return round(saturate(v)*1023.0)*(64.0/65535.0);
    return v;
}
float luma(Vertex v) : SV_Target {
    float3 rgb=encode_rgb(desktop.Sample(bilinear,v.uv).rgb);
    float y = dot(y_coeff.xyz,rgb)+y_coeff.w;
    return pack_plane(y*ranges.x+ranges.y);
}
float2 chroma(float3 linear_rgb) {
    float3 rgb=encode_rgb(linear_rgb);
    float2 uv=float2(dot(u_coeff.xyz,rgb)+u_coeff.w,dot(v_coeff.xyz,rgb)+v_coeff.w);
    uv=uv*ranges.z+ranges.w;
    return float2(pack_plane(uv.x),pack_plane(uv.y));
}
float2 chroma_native(Vertex v) : SV_Target {
    // Calculate the left tap in the vertex shader's coordinate system.
    float dx=(rotation & 1) ? sample_offset.y : sample_offset.x;
    return chroma((desktop.Sample(bilinear,v.uv).rgb+desktop.Sample(bilinear,v.uv-float2(dx,0)).rgb)*0.5);
}
float2 chroma_downscaled(Vertex v) : SV_Target {
    float3 sum=desktop.Sample(bilinear,v.upper.yw).rgb+desktop.Sample(bilinear,v.lower.yw).rgb;
    sum*=2;
    sum+=desktop.Sample(bilinear,v.upper.xw).rgb;
    sum+=desktop.Sample(bilinear,v.upper.zw).rgb;
    sum+=desktop.Sample(bilinear,v.lower.xw).rgb;
    sum+=desktop.Sample(bilinear,v.lower.zw).rgb;
    return chroma(sum*0.125);
}

// Unlike NV12/P010, each 4:4:4 output pixel samples one RGB location.
// Planar CUDA input stacks three full-size planes; AYUV stores V,U,Y in memory.
float3 full_chroma(float2 pixel) {
    float2 uv = (pixel - fit.xy) / fit.zw;
    if (any(uv < 0) || any(uv >= 1)) return 0;
    if (rotation==1) uv=float2(1-uv.y,uv.x);
    else if (rotation==2) uv=1-uv;
    else if (rotation==3) uv=float2(uv.y,1-uv.x);
    return encode_rgb(desktop.Sample(bilinear, uv).rgb);
}
uint4 ayuv(Vertex v) : SV_Target {
    float3 rgb = full_chroma(v.position.xy);
    return uint4(dot(v_coeff.xyz,rgb)+v_coeff.w,
                 dot(u_coeff.xyz,rgb)+u_coeff.w,
                 dot(y_coeff.xyz,rgb)+y_coeff.w, 0);
}
uint planar444(Vertex v) : SV_Target {
    uint plane = uint(v.position.y) / plane_height;
    float3 rgb = full_chroma(float2(v.position.x, v.position.y - plane * plane_height));
    float4 coeff = plane == 0 ? y_coeff : (plane == 1 ? u_coeff : v_coeff);
    return uint(clamp(dot(coeff.xyz,rgb)+coeff.w, 0, ten_bit ? 1023.0 : 255.0)) << pixel_shift;
}

Texture2D<float4> pointer_image : register(t1);
cbuffer Pointer : register(b1) {
    uint pointer_rotation;
    float pointer_white;
    float2 pointer_padding;
};
struct PointerVertex {
    float4 xy : SV_Position;
    float2 uv : TEXCOORD0;
};
PointerVertex pointer_vs(uint id : SV_VertexID) {
    PointerVertex v;
    float2 uv = id == 0 ? float2(0,1) : (id == 1 ? float2(0,-1) : float2(2,1));
    v.xy = float4(2*uv.x-1, 1-2*uv.y, 0, 1);
    if (pointer_rotation==1) uv=float2(1-uv.y, uv.x);
    else if (pointer_rotation==2) uv=1-uv;
    else if (pointer_rotation==3) uv=float2(uv.y, 1-uv.x);
    v.uv = uv;
    return v;
}
float4 pointer_ps(PointerVertex v) : SV_Target {
    float4 color = pointer_image.Sample(bilinear, v.uv);
    return float4(color.rgb * pointer_white, color.a);
}
