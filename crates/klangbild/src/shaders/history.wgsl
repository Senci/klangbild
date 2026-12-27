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
    _padding: vec2f,
    // Premultiplied colour of the lines that mark time without data.
    gap: vec4f,
}

@group(0) @binding(0) var<uniform> view: View;
// One row of bins per slot of the ring.
@group(0) @binding(1) var history: texture_2d<u32>;
@group(0) @binding(2) var palettes: texture_2d<f32>;
// First slot, number of rows, share of the next or (negative) previous row, and kinds of gaps.
@group(0) @binding(3) var columns: texture_2d<u32>;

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

fn bin_at(y: f32) -> f32 {
    let unit = 1.0 - y / view.size.y;
    var value = mix(view.axis_min, view.axis_max, unit);
    if view.logarithmic == 1u {
        value = exp(value);
    }
    return value * view.bin_scale + view.bin_offset;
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
    return select(f32(loudest), 0.0, loudest <= 1u);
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
    for (var row = 0u; row < column.y; row++) {
        level = max(level, row_level(column.x + row, low, high));
    }
    if toward != 0.0 && level > 0.0 {
        let other = row_level(column.x + select(slots - 1u, 1u, toward > 0.0), low, high);
        if other > 0.0 {
            level = mix(level, other, abs(toward));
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
    let position = clamp(level * view.level_scale + view.level_offset, 0.0, 1.0) * 255.0;
    let base = i32(floor(position));
    let palette = i32(view.palette);
    let a = textureLoad(palettes, vec2i(base, palette), 0).rgb;
    let b = textureLoad(palettes, vec2i(min(base + 1, 255), palette), 0).rgb;
    var colour = mix(a, b, fract(position));
    if missing {
        // Only a part of this pixel's time has no data: a veil marks it, and the peak shows through.
        let veil = min(view.gap * 2.0, vec4f(0.8));
        colour = veil.rgb + colour * (1.0 - veil.a);
    }
    return vec4f(colour, 1.0);
}
