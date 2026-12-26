// Pictures Vulkan copies, scales or clears in ways WebGPU's copies do not. What reads each kind
// of picture is written after this.

struct Params {
    // The rectangle read, in texels, and the one written.
    source: vec4<f32>,
    target_rect: vec4<f32>,
    // How deep in a volume, and the depth written.
    more: vec4<f32>,
    // A colour's bits, or the first byte read of a buffer and those of a row.
    colour: vec4<u32>,
}
@group(0) @binding(0) var<uniform> p: Params;

@vertex
fn whole(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let at = vec2<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0);
    return vec4<f32>(at, p.more.y, 1.0);
}

fn read_at(at: vec2<f32>) -> vec2<f32> {
    let part = (at - p.target_rect.xy) / (p.target_rect.zw - p.target_rect.xy);
    return p.source.xy + part * (p.source.zw - p.source.xy);
}
