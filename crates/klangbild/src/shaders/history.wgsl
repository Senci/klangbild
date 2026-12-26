// Spectrogram: maps panel pixels to a ring of quantized rows and colours them.

struct View {
    size: vec2f,
    // Rows of history per pixel, and rows between the newest one and the right edge.
    rows_per_px: f32,
    lag: f32,
    // Frequency range in axis units: Hz, ln(Hz) or Mel.
    axis_min: f32,
    axis_max: f32,
    // bin = axis value * bin_scale + bin_offset, after undoing the logarithm.
    bin_scale: f32,
    bin_offset: f32,
    // Stored value to palette position.
    level_scale: f32,
    level_offset: f32,
    // Slot of the newest row, and how many rows are valid.
    newest: u32,
    valid: u32,
    logarithmic: u32,
    palette: u32,
    _padding: vec2f,
    // Premultiplied colour of the lines that mark missing time.
    gap: vec4f,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var history: texture_2d<u32>;
@group(0) @binding(2) var palettes: texture_2d<f32>;

struct Vertex {
    @builtin(position) clip: vec4f,
    @location(0) at: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0), corner * view.size);
}

fn bin_at(y: f32) -> f32 {
    let unit = 1.0 - y / view.size.y;
    var value = mix(view.axis_min, view.axis_max, unit);
    if view.logarithmic == 1u {
        value = exp(value);
    }
    return value * view.bin_scale + view.bin_offset;
}

// Level of one row between two bins, or -1 if the row is missing.
fn row_level(age: i32, low: f32, high: f32) -> f32 {
    if age < 0 || u32(age) >= view.valid {
        return -1.0;
    }
    let slots = textureDimensions(history).y;
    let bins = i32(textureDimensions(history).x);
    let slot = i32((view.newest + slots - u32(age)) % slots);

    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let base = i32(floor(centre));
        let a = textureLoad(history, vec2i(clamp(base, 0, bins - 1), slot), 0).r;
        let b = textureLoad(history, vec2i(clamp(base + 1, 0, bins - 1), slot), 0).r;
        if a == 0u {
            return -1.0;
        }
        return mix(f32(a), f32(b), fract(centre));
    }

    // Several bins share this pixel: keep the loudest, so that narrow tones never vanish.
    let first = max(i32(ceil(low)), 0);
    let last = min(i32(floor(high)), bins - 1);
    let step = max((last - first) / 24, 1);
    var loudest = 0u;
    for (var bin = first; bin <= last; bin += step) {
        loudest = max(loudest, textureLoad(history, vec2i(bin, slot), 0).r);
    }
    if loudest == 0u {
        return -1.0;
    }
    return f32(loudest);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let low = bin_at(in.at.y + 0.5);
    let high = bin_at(in.at.y - 0.5);
    let age = (view.size.x - in.at.x) * view.rows_per_px + view.lag - 0.5;

    var level = -1.0;
    if view.rows_per_px < 1.0 {
        let base = floor(age);
        let newer = row_level(i32(base), low, high);
        let older = row_level(i32(base) + 1, low, high);
        if newer < 0.0 || older < 0.0 {
            level = select(older, newer, fract(age) < 0.5);
        } else {
            level = mix(newer, older, fract(age));
        }
    } else {
        let first = i32(round(age - view.rows_per_px * 0.5));
        let count = i32(ceil(view.rows_per_px));
        let step = max(count / 6, 1);
        for (var row = 0; row < count; row += step) {
            level = max(level, row_level(first + row, low, high));
        }
    }

    if level < 0.0 {
        // Missing time: faint diagonal lines, clearly not silence.
        let away = abs(fract((in.at.x + in.at.y) / 9.0) - 0.5) * 9.0;
        let line = clamp(1.2 - away, 0.0, 1.0);
        let inside = age >= 0.0 && age < f32(view.valid);
        return select(vec4f(0.0), view.gap * line, inside);
    }
    let position = clamp(level * view.level_scale + view.level_offset, 0.0, 1.0) * 255.0;
    let base = i32(floor(position));
    let palette = i32(view.palette);
    let a = textureLoad(palettes, vec2i(base, palette), 0).rgb;
    let b = textureLoad(palettes, vec2i(min(base + 1, 255), palette), 0).rgb;
    return vec4f(mix(a, b, fract(position)), 1.0);
}
