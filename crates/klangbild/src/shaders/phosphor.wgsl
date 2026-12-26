// Afterglow: fades the previous light, and turns accumulated light into colour.

struct View {
    color: vec4f,
    // Colour of very bright spots.
    hot: vec4f,
    // x: remaining share of the previous light.
    fade: vec4f,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var light: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn decay(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let previous = textureLoad(light, vec2i(at.xy), 0).r;
    return vec4f(max(previous * view.fade.x - 0.0004, 0.0));
}

struct Screen {
    @builtin(position) clip: vec4f,
    @location(0) at: vec2f,
}

@vertex
fn screen(@builtin(vertex_index) index: u32) -> Screen {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    let size = vec2f(textureDimensions(light));
    return Screen(vec4f(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0), corner * size);
}

@fragment
fn present(in: Screen) -> @location(0) vec4f {
    let amount = textureLoad(light, vec2i(in.at), 0).r;
    let glow = 1.0 - exp(-amount);
    let heat = 1.0 - exp(-amount * 0.18);
    return mix(view.color, view.hot, heat) * glow;
}
