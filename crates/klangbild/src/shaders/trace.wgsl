// Anti-aliased line segments with round caps, drawn as one quad each.

struct View {
    size: vec2f,
    half_width: f32,
    _padding: f32,
}

@group(0) @binding(0) var<uniform> view: View;

struct Segment {
    @location(0) head: vec2f,
    @location(1) tail: vec2f,
    // Premultiplied colour, or the light to add for the phosphor.
    @location(2) color: vec4f,
}

struct Vertex {
    @builtin(position) clip: vec4f,
    @location(0) at: vec2f,
    @location(1) @interpolate(flat) head: vec2f,
    @location(2) @interpolate(flat) tail: vec2f,
    @location(3) @interpolate(flat) color: vec4f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, segment: Segment) -> Vertex {
    let delta = segment.tail - segment.head;
    let span = length(delta);
    var along = vec2f(1.0, 0.0);
    if span > 0.0001 {
        along = delta / span;
    }
    let across = vec2f(-along.y, along.x);
    let reach = view.half_width + 1.0;
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    let start = select(segment.head - along * reach, segment.tail + along * reach, corner.x > 0.5);
    let at = start + across * reach * (corner.y * 2.0 - 1.0);
    let clip = vec4f(at.x / view.size.x * 2.0 - 1.0, 1.0 - at.y / view.size.y * 2.0, 0.0, 1.0);
    return Vertex(clip, at, segment.head, segment.tail, segment.color);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let delta = in.tail - in.head;
    let along = clamp(dot(in.at - in.head, delta) / max(dot(delta, delta), 0.0001), 0.0, 1.0);
    let away = length(in.at - in.head - delta * along);
    let softness = max(fwidth(away), 0.0001);
    let coverage = clamp((view.half_width - away) / softness + 0.5, 0.0, 1.0);
    return in.color * coverage;
}
