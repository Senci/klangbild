//! Colours, type and spacing. The only place that knows what the interface looks like.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Theme, style::HandleShape, vec2,
};

use crate::settings::{Accent, Density, Palette, ThemeChoice};

/// Entries of one palette.
pub const LUT: usize = 256;

pub fn resolve(choice: ThemeChoice, system: Option<Theme>) -> Theme {
    match choice {
        ThemeChoice::Light => Theme::Light,
        ThemeChoice::Dark => Theme::Dark,
        // Without a stated preference, dark keeps the signal readable.
        ThemeChoice::System => system.unwrap_or(Theme::Dark),
    }
}

/// Colours by role.
#[derive(Clone, Copy, PartialEq)]
pub struct Tokens {
    pub dark: bool,
    /// Toolbar and gaps.
    pub canvas: Color32,
    /// Panels, and the "silent" end of every palette.
    pub panel: Color32,
    /// Menus, dialogs and tooltips.
    pub raised: Color32,
    /// Fill of quiet controls.
    pub control: Color32,
    pub control_hover: Color32,
    pub hairline: Color32,
    pub grid: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    /// Axis labels and hints.
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    /// The second trace, next to the accent.
    pub trace: Color32,
    pub warning: Color32,
}

impl Tokens {
    pub fn new(theme: Theme, accent: Accent) -> Self {
        let (hue, chroma) = match accent {
            Accent::Teal => (186.0, 0.105),
            Accent::Blue => (252.0, 0.125),
            Accent::Violet => (296.0, 0.125),
            Accent::Rose => (8.0, 0.13),
            Accent::Graphite => (250.0, 0.012),
        };
        if theme == Theme::Dark {
            let accent = oklch(0.8, chroma, hue);
            Self {
                dark: true,
                canvas: oklch(0.155, 0.004, 250.0),
                panel: oklch(0.182, 0.005, 250.0),
                raised: oklch(0.225, 0.006, 250.0),
                control: white(10),
                control_hover: white(20),
                hairline: white(17),
                grid: white(15),
                text: oklch(0.935, 0.003, 250.0),
                text_muted: oklch(0.73, 0.008, 250.0),
                text_faint: oklch(0.58, 0.01, 250.0),
                accent,
                accent_soft: accent.gamma_multiply(0.16),
                on_accent: oklch(0.2, 0.03, hue),
                trace: oklch(0.72, 0.012, 250.0),
                warning: oklch(0.81, 0.13, 72.0),
            }
        } else {
            let accent = oklch(0.52, chroma * 0.95, hue);
            Self {
                dark: false,
                canvas: oklch(0.96, 0.002, 250.0),
                panel: oklch(0.99, 0.001, 250.0),
                raised: oklch(1.0, 0.0, 0.0),
                control: black(12),
                control_hover: black(22),
                hairline: black(28),
                grid: black(18),
                text: oklch(0.25, 0.008, 250.0),
                text_muted: oklch(0.45, 0.01, 250.0),
                text_faint: oklch(0.57, 0.01, 250.0),
                accent,
                accent_soft: accent.gamma_multiply(0.12),
                on_accent: oklch(0.99, 0.0, 0.0),
                trace: oklch(0.55, 0.012, 250.0),
                warning: oklch(0.56, 0.13, 55.0),
            }
        }
    }
}

fn white(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
}

fn black(alpha: u8) -> Color32 {
    Color32::from_black_alpha(alpha)
}

/// Type scale in points.
pub mod font {
    use super::{FontFamily, FontId};

    pub fn medium() -> FontFamily {
        FontFamily::Name("medium".into())
    }
    pub fn small() -> FontId {
        FontId::proportional(10.5)
    }
    pub fn label() -> FontId {
        FontId::proportional(11.5)
    }
    pub fn body() -> FontId {
        FontId::proportional(12.5)
    }
    pub fn strong() -> FontId {
        FontId::new(12.5, medium())
    }
    pub fn title() -> FontId {
        FontId::new(15.0, medium())
    }
    pub fn display() -> FontId {
        FontId::proportional(32.0)
    }
}

/// Bundled Inter with tabular figures; egui's own fonts and system fonts fill the gaps.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let inter = |bytes: &'static [u8]| Arc::new(FontData::from_static(bytes));
    fonts.font_data.insert(
        "inter".to_owned(),
        inter(include_bytes!("../assets/Inter-Regular.ttf")),
    );
    fonts.font_data.insert(
        "inter-medium".to_owned(),
        inter(include_bytes!("../assets/Inter-Medium.ttf")),
    );
    let regular = fonts.families.entry(FontFamily::Proportional).or_default();
    regular.insert(0, "inter".to_owned());
    let mut medium = regular.clone();
    medium.insert(0, "inter-medium".to_owned());
    fonts.families.insert(font::medium(), medium);
    ctx.set_fonts(fonts);
}

/// Sizes that follow the density setting.
#[derive(Clone, Copy, PartialEq)]
pub struct Metrics {
    pub toolbar: f32,
    pub header: f32,
    pub control: f32,
    pub row: f32,
}

impl Metrics {
    pub fn new(density: Density) -> Self {
        match density {
            Density::Comfortable => Self {
                toolbar: 44.0,
                header: 32.0,
                control: 26.0,
                row: 34.0,
            },
            Density::Compact => Self {
                toolbar: 34.0,
                header: 25.0,
                control: 22.0,
                row: 28.0,
            },
        }
    }
}

pub fn style(tokens: &Tokens, metrics: &Metrics, reduced_motion: bool) -> egui::Style {
    let mut style = egui::Style {
        animation_time: if reduced_motion { 0.0 } else { 0.12 },
        ..Default::default()
    };
    style.text_styles = [
        (TextStyle::Small, font::small()),
        (TextStyle::Body, font::body()),
        (TextStyle::Button, font::body()),
        (TextStyle::Heading, font::title()),
        (TextStyle::Monospace, FontId::monospace(12.0)),
    ]
    .into();

    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(8.0, 4.0);
    spacing.button_padding = vec2(9.0, 3.0);
    spacing.interact_size = vec2(24.0, metrics.control);
    spacing.menu_margin = Margin::same(6);
    spacing.window_margin = Margin::same(0);
    spacing.slider_rail_height = 3.0;
    spacing.scroll.floating = true;
    spacing.tooltip_width = 280.0;

    style.interaction.selectable_labels = false;
    style.interaction.tooltip_delay = 0.45;

    let visuals = &mut style.visuals;
    *visuals = if tokens.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(tokens.text_faint);
    visuals.panel_fill = tokens.canvas;
    visuals.window_fill = tokens.raised;
    visuals.extreme_bg_color = tokens.control;
    visuals.text_edit_bg_color = Some(tokens.control);
    visuals.window_stroke = Stroke::new(1.0, tokens.hairline);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(9);
    let shadow = |blur, alpha| Shadow {
        offset: [0, 6],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    };
    visuals.window_shadow = shadow(28, if tokens.dark { 110 } else { 40 });
    visuals.popup_shadow = shadow(20, if tokens.dark { 90 } else { 30 });
    visuals.selection.bg_fill = tokens.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, tokens.accent);
    visuals.hyperlink_color = tokens.accent;
    visuals.warn_fg_color = tokens.warning;
    visuals.error_fg_color = tokens.warning;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = HandleShape::Circle;
    visuals.text_cursor.stroke = Stroke::new(1.5, tokens.accent);

    let widgets = &mut visuals.widgets;
    let states = [
        (
            &mut widgets.noninteractive,
            Color32::TRANSPARENT,
            tokens.text_muted,
        ),
        (&mut widgets.inactive, tokens.control, tokens.text),
        (&mut widgets.hovered, tokens.control_hover, tokens.text),
        (&mut widgets.active, tokens.control_hover, tokens.text),
        (&mut widgets.open, tokens.control_hover, tokens.text),
    ];
    for (state, fill, text) in states {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0, text);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, tokens.hairline);
    style
}

pub fn dock_style(tokens: &Tokens, header: f32, locked: bool) -> egui_dock::Style {
    let mut style = egui_dock::Style {
        main_surface_border_stroke: Stroke::NONE,
        dock_area_padding: None,
        ..Default::default()
    };

    style.separator.width = 1.0;
    // The dock would change the shares for good to keep a distance, see `shares`.
    style.separator.extra = 0.0;
    style.separator.color_idle = tokens.hairline;
    let (hover, grab) = if locked {
        // A negative width leaves nothing to grab.
        (tokens.hairline, -1.0)
    } else {
        (tokens.accent, 8.0)
    };
    style.separator.extra_interact_width = grab;
    style.separator.color_hovered = hover;
    style.separator.color_dragged = hover;

    style.tab_bar.height = header;
    style.tab_bar.bg_fill = tokens.panel;
    style.tab_bar.hline_color = Color32::TRANSPARENT;
    style.tab_bar.show_scroll_bar_on_overflow = false;
    style.tab_bar.corner_radius = CornerRadius::ZERO;

    let tab = |text| egui_dock::TabInteractionStyle {
        outline_color: Color32::TRANSPARENT,
        corner_radius: CornerRadius::ZERO,
        bg_fill: Color32::TRANSPARENT,
        text_color: text,
    };
    style.tab.active = tab(tokens.text);
    style.tab.focused = tab(tokens.text);
    style.tab.hovered = tab(tokens.text);
    style.tab.inactive = tab(tokens.text_faint);
    let focused = |text| egui_dock::TabInteractionStyle {
        outline_color: tokens.accent,
        corner_radius: CornerRadius::same(5),
        ..tab(text)
    };
    style.tab.active_with_kb_focus = focused(tokens.text);
    style.tab.focused_with_kb_focus = focused(tokens.text);
    style.tab.inactive_with_kb_focus = focused(tokens.text);
    style.tab.tab_body.inner_margin = Margin::ZERO;
    style.tab.tab_body.stroke = Stroke::NONE;
    style.tab.tab_body.corner_radius = CornerRadius::ZERO;
    style.tab.tab_body.bg_fill = tokens.panel;

    // The cross appears when the pointer is on the tab; see `window::Viewer::on_tab_button`.
    style.buttons.close_tab_color = Color32::TRANSPARENT;
    style.buttons.close_tab_active_color = tokens.text;
    style.buttons.close_tab_bg_fill = Color32::TRANSPARENT;

    style.overlay.overlay_type = egui_dock::OverlayType::HighlightedAreas;
    style.overlay.selection_color = tokens.accent.gamma_multiply(0.22);
    style.overlay.selection_stroke_width = 1.5;
    style.overlay.surface_fade_opacity = 0.6;
    style
}

/// Colour table of a palette. It starts at the panel colour, so silence blends into the panel.
/// Its steps in OKLab grow evenly with the level: noise stays in the background and loud, close
/// bands stay apart. On paper they grow faster, because a tint on white stands out more.
pub fn lut(palette: Palette, theme: Theme) -> [Color32; LUT] {
    const FINE: usize = 1024;
    let dark = theme == Theme::Dark;
    let curve: Vec<[f32; 3]> = (0..FINE)
        .map(|index| palette_curve(palette, dark, index as f32 / (FINE - 1) as f32))
        .collect();
    let mut length = vec![0.0f32];
    for pair in curve.windows(2) {
        let step = distance(pair[0], pair[1]);
        length.push(length[length.len() - 1] + step);
    }
    let total = length[FINE - 1];
    std::array::from_fn(|index| {
        let unit = index as f32 / (LUT - 1) as f32;
        let wanted = total * unit.powf(if dark { 1.3 } else { 1.5 });
        let after = length.partition_point(|at| *at < wanted).min(FINE - 1);
        from_oklab(curve[after])
    })
}

fn palette_curve(palette: Palette, dark: bool, t: f32) -> [f32; 3] {
    // (position, hue, chroma)
    let stops: &[(f32, f32, f32)] = match palette {
        Palette::Lagoon => &[
            (0.0, 262.0, 0.005),
            (0.25, 262.0, 0.1),
            (0.55, 205.0, 0.115),
            (0.8, 165.0, 0.13),
            (1.0, 105.0, 0.1),
        ],
        Palette::Ember => &[
            (0.0, 285.0, 0.005),
            (0.25, 298.0, 0.13),
            (0.5, 358.0, 0.19),
            (0.75, 45.0 + 360.0, 0.17),
            (1.0, 95.0 + 360.0, 0.1),
        ],
        Palette::Aurora => &[
            (0.0, 290.0, 0.005),
            (0.3, 292.0, 0.14),
            (0.6, 225.0, 0.13),
            (0.85, 150.0, 0.17),
            (1.0, 118.0, 0.16),
        ],
        Palette::Mono => &[(0.0, 250.0, 0.004), (1.0, 250.0, 0.004)],
    };
    // On paper the path runs backwards, without its brightest hue, which would make noise glare.
    let along = if dark { t } else { 0.75 * (1.0 - t) };
    let sample = |at: f32| {
        let after = stops.iter().position(|stop| stop.0 >= at);
        let after = after.unwrap_or(stops.len() - 1).max(1);
        let (a, b) = (stops[after - 1], stops[after]);
        let local = ((at - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
        (a.1 + (b.1 - a.1) * local, a.2 + (b.2 - a.2) * local)
    };
    let hue = sample(along).0;
    let (lightness, chroma) = if dark {
        (0.182 + (0.965 - 0.182) * t, sample(along).1)
    } else {
        // Quiet levels are nearly grey, like pencil; colour comes with loudness.
        let ink = (t / 0.65).min(1.0);
        let chroma = sample(along.max(0.25)).1 * ink * ink * (3.0 - 2.0 * ink);
        (0.99 + (0.24 - 0.99) * t, chroma)
    };
    let radians = hue.to_radians();
    let mut chroma = chroma;
    loop {
        let lab = [lightness, chroma * radians.cos(), chroma * radians.sin()];
        if chroma < 0.002 || in_gamut(lab) {
            return lab;
        }
        chroma *= 0.97;
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let square = |index: usize| (a[index] - b[index]).powi(2);
    (square(0) + square(1) + square(2)).sqrt()
}

fn oklch(lightness: f32, chroma: f32, hue: f32) -> Color32 {
    let hue = hue.to_radians();
    from_oklab([lightness, chroma * hue.cos(), chroma * hue.sin()])
}

fn oklab_to_linear([l, a, b]: [f32; 3]) -> [f32; 3] {
    let long = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let medium = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let short = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * long - 3.307_711_6 * medium + 0.230_969_94 * short,
        -1.268_438 * long + 2.609_757_4 * medium - 0.341_319_4 * short,
        -0.004_196_086_3 * long - 0.703_418_6 * medium + 1.707_614_7 * short,
    ]
}

fn in_gamut(lab: [f32; 3]) -> bool {
    oklab_to_linear(lab)
        .iter()
        .all(|channel| (-0.001..=1.001).contains(channel))
}

fn from_oklab(lab: [f32; 3]) -> Color32 {
    let [r, g, b] = oklab_to_linear(lab).map(|linear| {
        let linear = linear.clamp(0.0, 1.0);
        let gamma = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (gamma * 255.0).round() as u8
    });
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Choice as _;

    #[test]
    fn system_follows_the_desktop_and_defaults_to_dark() {
        use ThemeChoice::{Dark, Light, System};
        assert_eq!(resolve(System, Some(Theme::Light)), Theme::Light);
        assert_eq!(resolve(System, Some(Theme::Dark)), Theme::Dark);
        assert_eq!(resolve(System, None), Theme::Dark);
        assert_eq!(resolve(Light, Some(Theme::Dark)), Theme::Light);
        assert_eq!(resolve(Dark, Some(Theme::Light)), Theme::Dark);
    }

    fn luminance(color: Color32) -> f32 {
        let linear = |channel: u8| egui::ecolor::linear_f32_from_gamma_u8(channel);
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn palettes_start_at_the_panel_and_change_evenly_in_brightness() {
        for theme in [Theme::Dark, Theme::Light] {
            let panel = Tokens::new(theme, Accent::Teal).panel;
            for palette in Palette::ALL {
                let lut = lut(*palette, theme);
                assert!(contrast(lut[0], panel) < 1.03, "{palette:?}");
                assert!(contrast(lut[LUT - 1], panel) > 10.0, "{palette:?}");
                for index in (0..LUT - 16).step_by(16) {
                    let (a, b) = (luminance(lut[index]), luminance(lut[index + 16]));
                    let rising = theme == Theme::Dark;
                    assert!((b > a) == rising, "{palette:?} at {index}");
                }
            }
        }
    }

    #[test]
    fn quiet_levels_recede_on_paper() {
        let panel = Tokens::new(Theme::Light, Accent::Teal).panel;
        let tint = |color: Color32| {
            let [r, g, b, _] = color.to_array();
            r.max(g).max(b) - r.min(g).min(b)
        };
        for palette in Palette::ALL {
            let lut = lut(*palette, Theme::Light);
            for color in &lut[..LUT / 4] {
                assert!(contrast(*color, panel) < 1.4, "{palette:?}: {color:?}");
                assert!(tint(*color) < 24, "{palette:?}: {color:?}");
            }
        }
    }

    #[test]
    fn text_is_readable_in_every_theme() {
        for theme in [Theme::Dark, Theme::Light] {
            for accent in Accent::ALL {
                let tokens = Tokens::new(theme, *accent);
                for surface in [tokens.canvas, tokens.panel, tokens.raised] {
                    assert!(contrast(tokens.text, surface) > 7.0);
                    assert!(contrast(tokens.text_muted, surface) > 4.5);
                    assert!(contrast(tokens.accent, surface) > 4.0, "{accent:?}");
                    assert!(contrast(tokens.warning, surface) > 4.0);
                }
                assert!(contrast(tokens.text_faint, tokens.panel) > 3.8);
                assert!(contrast(tokens.on_accent, tokens.accent) > 4.5);
            }
        }
    }
}
