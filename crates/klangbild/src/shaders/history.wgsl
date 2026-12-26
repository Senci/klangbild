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

// How long ago the vertical line at `x` pixels is, in rows. Row `n` is centred at `n`.
fn age_at(x: f32) -> f32 {
    return (view.size.x - x) * view.rows_per_px + view.lag - 0.5;
}

fn is_held(age: i32) -> bool {
    return age >= 0 && u32(age) < view.valid;
}

// Level of one held row between two bins, 0 if there is no data for these bins, or -1 if the row is
// missing. `HistoryView::read` does the same, so that the pointer reads what is drawn.
fn row_level(age: i32, low: f32, high: f32) -> f32 {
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
        if a == 1u || b == 1u {
            // Nothing to blend with.
            let nearest = select(b, a, fract(centre) < 0.5);
            return select(f32(nearest), 0.0, nearest == 1u);
        }
        return mix(f32(a), f32(b), fract(centre));
    }

    // Several bins share this pixel: keep the loudest of all of them, so that narrow tones never
    // vanish. Every bin belongs to one pixel, so a frame reads each one about once.
    let first = clamp(i32(ceil(low)), 0, bins - 1);
    let last = clamp(i32(ceil(high)) - 1, first, bins - 1);
    var loudest = 0u;
    for (var bin = first; bin <= last; bin++) {
        loudest = max(loudest, textureLoad(history, vec2i(bin, slot), 0).r);
    }
    if loudest <= 1u {
        return f32(loudest) - 1.0;
    }
    return f32(loudest);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    // Edges of this pixel, equal to those of its neighbours.
    let pixel = floor(in.at);
    let low = bin_at(pixel.y + 1.0);
    let high = bin_at(pixel.y);

    var level = -1.0;
    var missing = false;
    if view.rows_per_px < 1.0 {
        let age = age_at(pixel.x + 0.5);
        let base = i32(floor(age));
        let near = select(base + 1, base, fract(age) < 0.5);
        if is_held(near) {
            level = row_level(near, low, high);
            missing = level < 0.0;
            let far = 2 * base + 1 - near;
            if level > 0.0 && is_held(far) {
                let other = row_level(far, low, high);
                if other > 0.0 {
                    level = mix(level, other, abs(age - f32(near)));
                }
            }
        }
    } else {
        let first = i32(ceil(age_at(pixel.x + 1.0)));
        let end = i32(ceil(age_at(pixel.x)));
        for (var row = first; row < end; row++) {
            if is_held(row) {
                let held = row_level(row, low, high);
                level = max(level, held);
                missing = missing || held < 0.0;
            }
        }
    }

    if level <= 0.0 {
        // Faint diagonal lines, clearly not silence: rising where time is missing, falling where
        // there is no data for the frequency.
        let slope = select(in.at.x - in.at.y, in.at.x + in.at.y, missing);
        let away = abs(fract(slope / 9.0) - 0.5) * 9.0;
        let line = clamp(1.2 - away, 0.0, 1.0);
        return select(vec4f(0.0), view.gap * line, missing || level == 0.0);
    }
    let position = clamp(level * view.level_scale + view.level_offset, 0.0, 1.0) * 255.0;
    let base = i32(floor(position));
    let palette = i32(view.palette);
    let a = textureLoad(palettes, vec2i(base, palette), 0).rgb;
    let b = textureLoad(palettes, vec2i(min(base + 1, 255), palette), 0).rgb;
    var colour = mix(a, b, fract(position));
    if missing {
        // Only a part of this pixel's time is missing: a veil marks it, and the peak shows through.
        let veil = min(view.gap * 2.0, vec4f(0.8));
        colour = veil.rgb + colour * (1.0 - veil.a);
    }
    return vec4f(colour, 1.0);
}
