// Spectrogram: colours the rows that every column of pixels has. Which ones that are is worked out
// from their time stamps in `time.rs`.

struct View {
    size: vec2f,
    // Stored value to palette position.
    level_scale: f32,
    level_offset: f32,
    palette: u32,
    // Colours only: share of the palette per octave above 1 kHz, and exponent of the brightness.
    tilt: f32,
    contrast: f32,
    padding: u32,
    // Premultiplied colour of the lines that mark time without data.
    gap: vec4f,
    // Mid + Side blend enabled, light theme enabled.
    blend: vec2f,
    more_padding: vec2f,
}

@group(0) @binding(0) var<uniform> view: View;
// One row of bins per slot of the ring.
@group(0) @binding(1) var history: texture_2d<u32>;
@group(0) @binding(2) var palettes: texture_2d<f32>;
// First slot, number of rows, share of the next or (negative) previous row, and kinds of gaps.
@group(0) @binding(3) var columns: texture_2d<u32>;
@group(0) @binding(4) var side_history: texture_2d<u32>;
// What each line of pixels shows, as in `scan.rs`: first bin of its own and how many, the bin below
// its middle, share of the next one, and octaves above 1 kHz.
@group(0) @binding(5) var lines: texture_2d<u32>;
// Power of every stored level, 256 in each row. The pointer has the same ones, so both always find
// the same pair to be the loudest.
@group(0) @binding(6) var powers: texture_2d<f32>;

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

struct Line {
    first: i32,
    count: i32,
    base: i32,
    part: f32,
    octaves: f32,
}

fn line_at(y: f32) -> Line {
    let last = i32(textureDimensions(lines).x) - 1;
    let line = textureLoad(lines, vec2i(clamp(i32(y), 0, last), 0), 0);
    let own = vec2i(i32(line.x & 0xffffu), i32(line.x >> 16u));
    return Line(own.x, own.y, i32(line.y), bitcast<f32>(line.z), bitcast<f32>(line.w));
}

// Position in the palette. Without tilt and contrast nothing is added to the level.
fn brightness(level: f32, octaves: f32) -> f32 {
    var unit = level * view.level_scale + view.level_offset;
    if view.tilt != 0.0 {
        unit += view.tilt * octaves;
    }
    unit = clamp(unit, 0.0, 1.0);
    if view.contrast != 1.0 && unit > 0.0 {
        unit = pow(unit, view.contrast);
    }
    return unit;
}

fn bin_level(slot: i32, bin: i32) -> f32 {
    let stored = textureLoad(history, vec2i(bin, slot), 0).r;
    return select(f32(stored), 0.0, stored <= 1u);
}

// Level of one row in a line, or 0 if there is no data for these bins. `Line::level` does the same,
// so that the pointer reads what is drawn.
fn row_level(row: u32, line: Line) -> f32 {
    let slot = i32(row % textureDimensions(history).y);
    // A bin whose middle is in this line is in no other one, so it must not get darker here. Every
    // bin belongs to one line, so a frame reads each one about once.
    var own = 0.0;
    for (var bin = line.first; bin < line.first + line.count; bin++) {
        own = max(own, bin_level(slot, bin));
    }
    if line.part == 0.0 {
        if line.count == 0 { own = bin_level(slot, line.base); }
        return own;
    }
    let a = bin_level(slot, line.base);
    let b = bin_level(slot, line.base + 1);
    if a == 0.0 || b == 0.0 {
        // Nothing to blend with.
        return select(b, a, line.part < 0.5);
    }
    return max(own, mix(a, b, line.part));
}

// Both components ALWAYS come from the same bin and row. Never combine independent maxima.
fn power(stored: u32) -> f32 {
    if stored <= 2u { return 0.0; }
    return textureLoad(powers, vec2i(i32(stored & 255u), i32(stored >> 8u)), 0).r;
}

fn bin_pair(slot: i32, bin: i32) -> vec2f {
    let at = vec2i(bin, slot);
    let stored = vec2u(textureLoad(history, at, 0).r, textureLoad(side_history, at, 0).r);
    if any(stored <= vec2u(1u)) { return vec2f(-1.0); }
    return vec2f(power(stored.x), power(stored.y));
}

fn pair_sum(pair: vec2f) -> f32 { return pair.x + pair.y; }

// Whether a pair takes the place of another one. As in `mid_side.rs`: what is only louder by
// rounding is not, so the first one stays.
fn is_louder(pair: vec2f, best: vec2f) -> bool {
    return pair.x >= 0.0 && (best.x < 0.0 || pair_sum(pair) > pair_sum(best) * 1.0001);
}

fn row_pair(row: u32, line: Line) -> vec2f {
    let slot = i32(row % textureDimensions(history).y);
    var own = vec2f(-1.0);
    for (var bin = line.first; bin < line.first + line.count; bin++) {
        let candidate = bin_pair(slot, bin);
        if is_louder(candidate, own) { own = candidate; }
    }
    if line.part == 0.0 {
        if line.count == 0 { own = bin_pair(slot, line.base); }
        return own;
    }
    let a = bin_pair(slot, line.base);
    let b = bin_pair(slot, line.base + 1);
    if a.x < 0.0 || b.x < 0.0 { return select(b, a, line.part < 0.5); }
    let between = mix(a, b, line.part);
    return select(own, between, is_louder(between, own));
}

fn column_pair(column: vec4u, line: Line) -> vec2f {
    var pair = vec2f(-1.0);
    for (var row = 0u; row < column.y; row++) {
        let candidate = row_pair(column.x + row, line);
        if is_louder(candidate, pair) { pair = candidate; }
    }
    let toward = bitcast<f32>(column.z);
    if toward != 0.0 && pair.x >= 0.0 {
        let slots = textureDimensions(history).y;
        let other = row_pair(column.x + select(slots - 1u, 1u, toward > 0.0), line);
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
    let pixel = floor(in.at);
    let line = line_at(pixel.y);

    let slots = textureDimensions(history).y;
    let last = i32(textureDimensions(columns).x) - 1;
    let column = textureLoad(columns, vec2i(clamp(i32(pixel.x), 0, last), 0), 0);
    let toward = bitcast<f32>(column.z);
    var level = -1.0;
    if view.blend.x != 1.0 {
        for (var row = 0u; row < column.y; row++) {
            level = max(level, row_level(column.x + row, line));
        }
        if toward != 0.0 && level > 0.0 {
            let other = row_level(column.x + select(slots - 1u, 1u, toward > 0.0), line);
            if other > 0.0 {
                level = mix(level, other, abs(toward));
            }
        }
    }

    var pair = vec2f(-1.0);
    if view.blend.x == 1.0 {
        pair = column_pair(column, line);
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
        var stroke = clamp(1.2 - away, 0.0, 1.0);
        if !falling && (column.w & LOST) == 0u && fract((in.at.x - in.at.y) / 9.0) < 0.5 {
            stroke = 0.0;
        }
        return view.gap * stroke;
    }
    let position = brightness(level, line.octaves) * 255.0;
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
