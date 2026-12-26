struct Layer {
    // Where it goes on the target, in clip space: left, top, right, bottom.
    frame: vec4f,
    // Which part of the picture, from 0 to 1: left, top, right, bottom.
    crop: vec4f,
    // The middles of the outermost texels of that part, which sampling stays between.
    edge: vec4f,
    colour: vec4f,
    // 1: flipped across, 2: flipped down, 4: then turned a quarter clockwise.
    transform: u32,
    // 1: as it is, 2: its colour holds its alpha, 3: it does not.
    blend: u32,
    // Whether there is a picture, or the colour alone.
    pictured: u32,
    alpha: f32,
}

@group(0) @binding(0) var<uniform> layer: Layer;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;

struct Corner {
    @builtin(position) at: vec4f,
    @location(0) place: vec2f,
}

@vertex
fn corner(@builtin(vertex_index) nth: u32) -> Corner {
    let shown = vec2f(f32(nth & 1u), f32(nth >> 1u));
    var place = shown;
    if (layer.transform & 4u) != 0u { place = vec2f(shown.y, 1.0 - shown.x); }
    if (layer.transform & 1u) != 0u { place.x = 1.0 - place.x; }
    if (layer.transform & 2u) != 0u { place.y = 1.0 - place.y; }
    var out: Corner;
    out.at = vec4f(mix(layer.frame.xy, layer.frame.zw, shown), 0.0, 1.0);
    out.place = mix(layer.crop.xy, layer.crop.zw, place);
    return out;
}

@fragment
fn colour(in: Corner) -> @location(0) vec4f {
    var out = layer.colour;
    if layer.pictured != 0u {
        let place = clamp(in.place, layer.edge.xy, layer.edge.zw);
        out = textureSampleLevel(picture, smooth_sampler, place, 0.0);
    }
    if layer.blend == 3u { out = vec4f(out.rgb * out.a, out.a); }
    if layer.blend == 1u { out.a = 1.0; }
    return out * layer.alpha;
}
