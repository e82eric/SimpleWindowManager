// egui's meshes for `egui_d3d11`, drawn the way egui_glow draws them: vertex colors
// and textures are both in gamma space and multiplied there, with premultiplied
// alpha, onto a target that is not sRGB.
//
// build.rs compiles this with the Windows SDK's fxc as part of every build.

cbuffer Screen : register(b0) {
    // The target's size in egui points.
    float2 screen_size;
    float2 padding;
};

struct VertexIn {
    float2 pos : POSITION;
    float2 uv : TEXCOORD;
    // Color32, read as UNORM: gamma-space and premultiplied.
    float4 color : COLOR;
};

struct VertexOut {
    float4 pos : SV_Position;
    float4 color : COLOR;
    float2 uv : TEXCOORD;
};

VertexOut vs_main(VertexIn input) {
    VertexOut output;
    output.pos = float4(
        2.0 * input.pos.x / screen_size.x - 1.0,
        1.0 - 2.0 * input.pos.y / screen_size.y,
        0.0,
        1.0);
    output.color = input.color;
    output.uv = input.uv;
    return output;
}

Texture2D image : register(t0);
SamplerState image_sampler : register(s0);

float4 ps_main(VertexOut input) : SV_Target {
    return input.color * image.Sample(image_sampler, input.uv);
}
