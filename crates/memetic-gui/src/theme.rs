//! Design tokens (docs/UX.md §7) and egui style.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x11, 0x13, 0x18);
pub const SURFACE: Color32 = Color32::from_rgb(0x18, 0x1b, 0x22);
pub const RAISED: Color32 = Color32::from_rgb(0x1f, 0x23, 0x2c);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x3a);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xee);
pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xb2);
pub const PRIMARY: Color32 = Color32::from_rgb(0x2d, 0xd4, 0xbf);
pub const PRIMARY_DARK: Color32 = Color32::from_rgb(0x0f, 0x3d, 0x38);
pub const FROZEN: Color32 = Color32::from_rgb(0xf4, 0x72, 0xb6);
pub const ACCENT: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);
pub const ERROR: Color32 = Color32::from_rgb(0xf8, 0x71, 0x71);
pub const SUCCESS: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);

pub const RADIUS: u8 = 10;
pub const RADIUS_SM: u8 = 8;

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("phosphor".into(), Arc::new(FontData::from_static(include_bytes!("../assets/Phosphor.ttf"))));
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("phosphor".into());
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(22.0)),
            (TextStyle::Body, FontId::proportional(14.5)),
            (TextStyle::Button, FontId::proportional(14.5)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, FontId::monospace(14.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.window_margin = Margin::same(16);
        s.spacing.menu_margin = Margin::same(8);

        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.extreme_bg_color = Color32::from_rgb(0x0c, 0x0e, 0x12);
        v.faint_bg_color = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(RADIUS);
        v.menu_corner_radius = CornerRadius::same(RADIUS_SM);
        v.selection.bg_fill = PRIMARY_DARK;
        v.selection.stroke = Stroke::new(1.0, PRIMARY);
        v.hyperlink_color = PRIMARY;
        v.override_text_color = Some(TEXT);
        let r = CornerRadius::same(RADIUS_SM);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x28, 0x2d, 0x38);
        v.widgets.hovered.bg_fill = Color32::from_rgb(0x28, 0x2d, 0x38);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, PRIMARY);
        v.widgets.active.weak_bg_fill = PRIMARY_DARK;
        v.widgets.active.bg_fill = PRIMARY_DARK;
        v.widgets.active.bg_stroke = Stroke::new(1.0, PRIMARY);
    });
}
