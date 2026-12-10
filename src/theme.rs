use crate::settings;
use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, Theme, ThemePreference,
    vec2,
};

pub struct Palette {
    pub background: Color32,
    pub surface: Color32,
    pub border: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub action: Color32,
    pub action_ink: Color32,
    pub error: Color32,
}

impl Palette {
    pub fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self {
                background: rgb(18, 24, 23),
                surface: rgb(28, 37, 34),
                border: rgb(62, 79, 73),
                ink: rgb(237, 245, 241),
                muted: rgb(176, 195, 188),
                accent: rgb(170, 236, 186),
                action: rgb(170, 236, 186),
                action_ink: rgb(18, 47, 28),
                error: rgb(255, 171, 168),
            },
            Theme::Light => Self {
                background: rgb(242, 247, 243),
                surface: Color32::WHITE,
                border: rgb(184, 201, 191),
                ink: rgb(22, 38, 29),
                muted: rgb(69, 92, 80),
                accent: rgb(30, 101, 57),
                action: rgb(30, 101, 57),
                action_ink: Color32::WHITE,
                error: rgb(163, 40, 35),
            },
        }
    }
}

fn rgb(red: u8, green: u8, blue: u8) -> Color32 {
    Color32::from_rgb(red, green, blue)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    pub theme: ThemePreference,
    pub scale: u16,
    pub animate: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            scale: 100,
            animate: false,
        }
    }
}

impl Appearance {
    const FILE: &str = "appearance";
    pub const SCALES: [u16; 5] = [100, 125, 150, 175, 200];
    pub const THEMES: [(ThemePreference, &str); 3] = [
        (ThemePreference::System, "Системная"),
        (ThemePreference::Light, "Светлая"),
        (ThemePreference::Dark, "Тёмная"),
    ];

    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split_whitespace();
        let theme = match fields.next()? {
            "system" => ThemePreference::System,
            "light" => ThemePreference::Light,
            "dark" => ThemePreference::Dark,
            _ => return None,
        };
        let scale = fields.next()?.parse().ok()?;
        let animate = fields.next()?.parse().ok()?;
        (Self::SCALES.contains(&scale) && fields.next().is_none()).then_some(Self {
            theme,
            scale,
            animate,
        })
    }

    pub fn load() -> (Self, Option<String>) {
        match settings::read(Self::FILE) {
            Ok(text) => Self::parse(&text).map_or_else(
                || {
                    (
                        Self::default(),
                        Some(
                            "Профиль оформления повреждён. Применены настройки по умолчанию."
                                .into(),
                        ),
                    )
                },
                |appearance| (appearance, None),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (
                Self::default(),
                Some(format!("Не удалось прочитать оформление. {error}")),
            ),
        }
    }

    pub fn save(self) -> std::io::Result<()> {
        let theme = match self.theme {
            ThemePreference::System => "system",
            ThemePreference::Light => "light",
            ThemePreference::Dark => "dark",
        };
        settings::write(
            Self::FILE,
            &format!("{theme} {} {}\n", self.scale, self.animate),
        )
    }

    pub fn apply(self, ctx: &egui::Context) {
        ctx.set_theme(self.theme);
        ctx.set_zoom_factor(f32::from(self.scale) / 100.0);
    }
}

pub fn heading(text: impl Into<String>, size: f32, ink: Color32) -> RichText {
    RichText::new(text)
        .family(FontFamily::Name("heading".into()))
        .size(size)
        .color(ink)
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
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    for theme in [Theme::Light, Theme::Dark] {
        let colors = Palette::for_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style.animation_time = 0.0;
            let visuals = &mut style.visuals;
            visuals.panel_fill = colors.background;
            visuals.window_fill = colors.surface;
            visuals.extreme_bg_color = colors.background;
            visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors.border);
            visuals.widgets.noninteractive.fg_stroke.color = colors.ink;
            visuals.widgets.inactive.weak_bg_fill = colors.surface;
            visuals.widgets.inactive.fg_stroke.color = colors.ink;
            visuals.widgets.hovered.fg_stroke.color = colors.ink;
            visuals.widgets.active.bg_stroke = Stroke::new(2.0_f32, colors.accent);
            visuals.widgets.active.fg_stroke.color = colors.ink;
            visuals.selection.bg_fill = if visuals.dark_mode {
                rgb(49, 80, 62)
            } else {
                rgb(217, 240, 223)
            };
            visuals.selection.stroke = Stroke::new(1.5_f32, colors.accent);
            style.spacing.item_spacing = vec2(9.0, 7.0);
            style.spacing.button_padding = vec2(12.0, 7.0);
            style
                .text_styles
                .get_mut(&egui::TextStyle::Body)
                .unwrap()
                .size = 17.0;
            style
                .text_styles
                .get_mut(&egui::TextStyle::Button)
                .unwrap()
                .size = 16.0;
        });
    }
}

pub fn wordmark(ui: &mut egui::Ui, colors: &Palette) {
    let (area, _) = ui.allocate_exact_size(vec2(29.0, 28.0), egui::Sense::hover());
    for (x, y, width) in [(0.0, 5.0, 27.0), (3.0, 16.0, 17.0)] {
        let start = area.min + vec2(x, y);
        let points = [
            vec2(4.0, 0.0),
            vec2(width, 0.0),
            vec2(width - 4.0, 8.0),
            vec2(0.0, 8.0),
        ];
        ui.painter().add(egui::Shape::convex_polygon(
            points.map(|v| start + v).to_vec(),
            colors.accent,
            Stroke::NONE,
        ));
    }
    ui.label(heading("TapShift", 27.0, colors.ink));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_system_themes_and_forced_modes_keep_their_own_palette() {
        let ctx = egui::Context::default();
        apply(&ctx);
        for theme in [Theme::Light, Theme::Dark] {
            let input = egui::RawInput {
                system_theme: Some(theme),
                ..Default::default()
            };
            let _ = ctx.run(input, |_| {});
            assert_eq!(ctx.theme(), theme);
            let colors = Palette::for_theme(theme);
            assert_eq!(ctx.style().visuals.text_color(), colors.ink);
            assert_eq!(ctx.style().visuals.panel_fill, colors.background);
        }
        let custom = Appearance::parse("light 175 true\n").unwrap();
        custom.apply(&ctx);
        let _ = ctx.run(
            egui::RawInput {
                system_theme: Some(Theme::Dark),
                ..Default::default()
            },
            |_| {},
        );
        assert_eq!(ctx.theme(), Theme::Light);
        assert_eq!(ctx.zoom_factor(), 1.75);
        assert!(Appearance::parse("dark 0 true").is_none());
    }
}
