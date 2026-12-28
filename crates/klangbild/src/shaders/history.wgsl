// Spectrogram: colours the rows that every column of pixels has. Which ones that are is worked out
// from their time stamps in `time.rs`.

struct View {
    size: vec2f,
    // Frequency range in axis units: Hz, ln(Hz) or Mel.
    axis_min: f32,
    axis_max: f32,
    // bin = axis value * bin_scale + bin_offset, after undoing the logarithm.
    bin_scale: f32,
    bin_offset: f32,
    // Stored value to palette position.
    level_scale: f32,
    level_offset: f32,
    logarithmic: u32,
    palette: u32,
    // Mid + Side blend enabled, light theme enabled.
    blend: vec2f,
    // Premultiplied colour of the lines that mark time without data.
    gap: vec4f,
    // Colours only: share of the palette per octave above 1 kHz, and exponent of the brightness.
    tilt: f32,
    contrast: f32,
    // The axis is in Mel.
    mel: u32,
    padding: u32,
}

@group(0) @binding(0) var<uniform> view: View;
// One row of bins per slot of the ring.
@group(0) @binding(1) var history: texture_2d<u32>;
@group(0) @binding(2) var palettes: texture_2d<f32>;
// First slot, number of rows, share of the next or (negative) previous row, and kinds of gaps.
@group(0) @binding(3) var columns: texture_2d<u32>;
@group(0) @binding(4) var side_history: texture_2d<u32>;

// Bits of `Gap`.
const LOST = 1u;
const UNANALYSED = 2u;

struct Vertex {
    @builtin(position) clip: vec4f,
    @location(0) at: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0), corner * view.size);
}

fn axis_at(y: f32) -> f32 {
    let unit = 1.0 - y / view.size.y;
    let value = mix(view.axis_min, view.axis_max, unit);
    if view.logarithmic == 1u {
        return exp(value);
    }
    return value;
}

fn bin_at(y: f32) -> f32 {
    return axis_at(y) * view.bin_scale + view.bin_offset;
}

// Position in the palette. Without tilt and contrast nothing is added to the level.
fn brightness(level: f32, y: f32) -> f32 {
    var unit = level * view.level_scale + view.level_offset;
    if view.tilt != 0.0 {
        var hz = axis_at(y);
        if view.mel == 1u {
            hz = 700.0 * (pow(10.0, hz / 2595.0) - 1.0);
        }
        unit += view.tilt * log2(max(hz, 20.0) / 1000.0);
    }
    unit = clamp(unit, 0.0, 1.0);
    if view.contrast != 1.0 && unit > 0.0 {
        unit = pow(unit, view.contrast);
    }
    return unit;
}

// Level of one row between two bins, or 0 if there is no data for these bins. `HistoryView::read`
// does the same, so that the pointer reads what is drawn.
fn row_level(row: u32, low: f32, high: f32) -> f32 {
    let slot = i32(row % textureDimensions(history).y);
    let bins = i32(textureDimensions(history).x);

    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let base = i32(floor(centre));
        let a = textureLoad(history, vec2i(clamp(base, 0, bins - 1), slot), 0).r;
        let b = textureLoad(history, vec2i(clamp(base + 1, 0, bins - 1), slot), 0).r;
        if a <= 1u || b <= 1u {
            // Nothing to blend with.
            let nearest = select(b, a, fract(centre) < 0.5);
            return select(f32(nearest), 0.0, nearest <= 1u);
        }
        // A bin whose place is in this pixel is not in another one, so it must not get darker here.
        let level = mix(f32(a), f32(b), fract(centre));
        let own = i32(ceil(low));
        return select(level, max(level, f32(select(b, a, own == base))), f32(own) < high);
    }

    // Several bins share this pixel: keep the loudest of all of them, so that narrow tones never
    // vanish. Every bin belongs to one pixel, so a frame reads each one about once.
    let first = clamp(i32(ceil(low)), 0, bins - 1);
    let last = clamp(i32(ceil(high)) - 1, first, bins - 1);
    var loudest = 0u;
    for (var bin = first; bin <= last; bin++) {
        loudest = max(loudest, textureLoad(history, vec2i(bin, slot), 0).r);
    }
    return select(f32(loudest), 0.0, loudest <= 1u);
}

// Both components ALWAYS come from the same bin and row. Never combine independent maxima.
fn bin_pair(row: u32, bin: i32) -> vec2f {
    let slot = i32(row % textureDimensions(history).y);
    let at = vec2i(clamp(bin, 0, i32(textureDimensions(history).x) - 1), slot);
    let stored = vec2u(textureLoad(history, at, 0).r, textureLoad(side_history, at, 0).r);
    if any(stored <= vec2u(1u)) { return vec2f(-1.0); }
    let db = -110.0 + (vec2f(stored) - 1.0) * (130.0 / 65534.0);
    return select(pow(vec2f(10.0), db * 0.1), vec2f(0.0), stored <= vec2u(2u));
}

fn pair_sum(pair: vec2f) -> f32 { return pair.x + pair.y; }

fn row_pair(row: u32, low: f32, high: f32) -> vec2f {
    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let base = i32(floor(centre));
        let a = bin_pair(row, base);
        let b = bin_pair(row, base + 1);
        if a.x < 0.0 || b.x < 0.0 { return select(b, a, fract(centre) < 0.5); }
        let between = mix(a, b, fract(centre));
        let own = i32(ceil(low));
        let bin = select(b, a, own == base);
        return select(between, bin, f32(own) < high && pair_sum(bin) > pair_sum(between));
    }
    let last_bin = i32(textureDimensions(history).x) - 1;
    let first = clamp(i32(ceil(low)), 0, last_bin);
    let last = clamp(i32(ceil(high)) - 1, first, last_bin);
    var pair = vec2f(-1.0);
    for (var bin = first; bin <= last; bin++) {
        let candidate = bin_pair(row, bin);
        if pair_sum(candidate) > pair_sum(pair) { pair = candidate; }
    }
    return pair;
}

fn column_pair(column: vec4u, low: f32, high: f32) -> vec2f {
    var pair = vec2f(-1.0);
    for (var row = 0u; row < column.y; row++) {
        let candidate = row_pair(column.x + row, low, high);
        if pair_sum(candidate) > pair_sum(pair) { pair = candidate; }
    }
    let toward = bitcast<f32>(column.z);
    if toward != 0.0 && pair.x >= 0.0 {
        let slots = textureDimensions(history).y;
        let other = row_pair(column.x + select(slots - 1u, 1u, toward > 0.0), low, high);
        if other.x >= 0.0 { pair = mix(pair, other, abs(toward)); }
    }
    return pair;
}

fn blend_colour(fraction: f32, unit: f32) -> vec3f {
    // Fixed luminance across hue: brightness follows stereo-equivalent mean power only.
    let blue = vec3f(0.22, 0.52, 0.95);
    let neutral = vec3f(0.55);
    let amber = vec3f(0.95, 0.55, 0.12);
    var hue = mix(blue, neutral, fraction * 2.0);
    if fraction >= 0.5 { hue = mix(neutral, amber, (fraction - 0.5) * 2.0); }
    hue *= 0.40 / dot(hue, vec3f(0.2126, 0.7152, 0.0722));
    var background = vec3f(0.025, 0.030, 0.040);
    if view.blend.y == 1.0 { background = vec3f(0.96); }
    return mix(background, hue, unit);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    // Edges of this pixel, equal to those of its neighbours.
    let pixel = floor(in.at);
    let low = bin_at(pixel.y + 1.0);
    let high = bin_at(pixel.y);

    let slots = textureDimensions(history).y;
    let last = i32(textureDimensions(columns).x) - 1;
    let column = textureLoad(columns, vec2i(clamp(i32(pixel.x), 0, last), 0), 0);
    let toward = bitcast<f32>(column.z);
    var level = -1.0;
    if view.blend.x != 1.0 {
        for (var row = 0u; row < column.y; row++) {
            level = max(level, row_level(column.x + row, low, high));
        }
        if toward != 0.0 && level > 0.0 {
            let other = row_level(column.x + select(slots - 1u, 1u, toward > 0.0), low, high);
            if other > 0.0 {
                level = mix(level, other, abs(toward));
            }
        }
    }

    var pair = vec2f(-1.0);
    if view.blend.x == 1.0 {
        pair = column_pair(column, low, high);
        level = -1.0;
        if pair.x >= 0.0 {
            let db = max(-110.0, 10.0 * log2(max(pair_sum(pair) * 0.5, 1e-11)) / log2(10.0));
            level = 1.0 + (db + 110.0) * (65534.0 / 130.0);
        }
    }

    let missing = (column.w & (LOST | UNANALYSED)) != 0u;
    if level <= 0.0 {
        if level < 0.0 && !missing {
            // Not analysed yet, no longer kept, or between two sources: calm, but not silence.
            return select(vec4f(0.0), view.gap * 0.5, column.w != 0u);
        }
        // Faint diagonal lines, clearly not silence: rising in a gap with input loss, the same
        // but broken where rows are only missing, falling where the frequency has no data.
        let falling = level == 0.0;
        let slope = select(in.at.x + in.at.y, in.at.x - in.at.y, falling);
        let away = abs(fract(slope / 9.0) - 0.5) * 9.0;
        var line = clamp(1.2 - away, 0.0, 1.0);
        if !falling && (column.w & LOST) == 0u && fract((in.at.x - in.at.y) / 9.0) < 0.5 {
            line = 0.0;
        }
        return view.gap * line;
    }
    let position = brightness(level, pixel.y + 0.5) * 255.0;
    let base = i32(floor(position));
    let palette = i32(view.palette);
    let a = textureLoad(palettes, vec2i(base, palette), 0).rgb;
    let b = textureLoad(palettes, vec2i(min(base + 1, 255), palette), 0).rgb;
    var colour = mix(a, b, fract(position));
    if view.blend.x == 1.0 {
        var fraction = 0.5;
        if pair_sum(pair) > 0.0 { fraction = pair.y / pair_sum(pair); }
        colour = blend_colour(fraction, position / 255.0);
    }
    if missing {
        // Only a part of this pixel's time has no data: a veil marks it, and the peak shows through.
        let veil = min(view.gap * 2.0, vec4f(0.8));
        colour = veil.rgb + colour * (1.0 - veil.a);
    }
    return vec4f(colour, 1.0);
}
