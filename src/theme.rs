use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, vec2};

pub const BG: Color32 = Color32::from_rgb(19, 23, 26);
pub const SURFACE: Color32 = Color32::from_rgb(30, 36, 39);
pub const LINE: Color32 = Color32::from_rgb(58, 68, 70);
pub const INK: Color32 = Color32::from_rgb(239, 243, 238);
pub const MUTED: Color32 = Color32::from_rgb(174, 186, 183);
pub const MINT: Color32 = Color32::from_rgb(176, 236, 179);

pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .family(FontFamily::Name("heading".into()))
        .size(size)
        .color(INK)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "source".into(),
        FontData::from_static(include_bytes!("../assets/fonts/SourceSans3-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "semibold".into(),
        FontData::from_static(include_bytes!("../assets/fonts/SourceSans3-Semibold.ttf")).into(),
    );
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "source".into());
    let mut bold = proportional.clone();
    bold.insert(0, "semibold".into());
    fonts
        .families
        .insert(FontFamily::Name("heading".into()), bold);
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|s| {
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = SURFACE;
        s.visuals.override_text_color = Some(INK);
        s.visuals.selection.bg_fill = Color32::from_rgb(54, 75, 58);
        s.visuals.selection.stroke = Stroke::new(1.5_f32, MINT);
        s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
        s.visuals.widgets.inactive.weak_bg_fill = SURFACE;
        s.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(49, 59, 57);
        s.spacing.item_spacing = vec2(10.0, 7.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.text_styles.get_mut(&egui::TextStyle::Body).unwrap().size = 17.0;
        s.text_styles
            .get_mut(&egui::TextStyle::Button)
            .unwrap()
            .size = 16.0;
    });
}

pub fn wordmark(ui: &mut egui::Ui) {
    let (area, _) = ui.allocate_exact_size(vec2(31.0, 32.0), egui::Sense::hover());
    for (x, y, width) in [(0.0, 6.0, 27.0), (3.0, 17.0, 17.0)] {
        let start = area.min + vec2(x, y);
        let points = [
            vec2(4.0, 0.0),
            vec2(width, 0.0),
            vec2(width - 4.0, 8.0),
            vec2(0.0, 8.0),
        ];
        ui.painter().add(egui::Shape::convex_polygon(
            points.map(|v| start + v).to_vec(),
            MINT,
            Stroke::NONE,
        ));
    }
    ui.label(heading("TapShift", 26.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_system_theme_keeps_body_text_readable_on_dark_panels() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let _ = ctx.run(input, |_| {});
        let style = ctx.style();
        assert_eq!(style.visuals.override_text_color, Some(INK));
        assert_eq!(style.visuals.panel_fill, BG);
    }
}
