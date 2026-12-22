//! Colors, fonts and text sizes.

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

pub const RAIL: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x22);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
pub const CHAT: Color32 = Color32::from_rgb(0x31, 0x33, 0x38);
pub const INPUT: Color32 = Color32::from_rgb(0x38, 0x3a, 0x40);
pub const HOVER: Color32 = Color32::from_rgb(0x35, 0x37, 0x3c);
pub const SELECTED: Color32 = Color32::from_rgb(0x40, 0x42, 0x49);
pub const PANEL: Color32 = Color32::from_rgb(0x23, 0x24, 0x28);
pub const EMBED: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
pub const CODE: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
pub const TEXT: Color32 = Color32::from_rgb(0xdb, 0xde, 0xe1);
pub const BRIGHT: Color32 = Color32::from_rgb(0xf2, 0xf3, 0xf5);
pub const MUTED: Color32 = Color32::from_rgb(0x94, 0x9b, 0xa4);
pub const FAINT: Color32 = Color32::from_rgb(0x6d, 0x6f, 0x78);
pub const LINK: Color32 = Color32::from_rgb(0x00, 0xa8, 0xfc);
/// The logo's blue-violet: the client's own accent.
pub const ACCENT: Color32 = Color32::from_rgb(0x73, 0x85, 0xd8);
pub const MENTION_BG: Color32 = Color32::from_rgb(0x3a, 0x3d, 0x5c);
pub const MENTION_TEXT: Color32 = Color32::from_rgb(0xc9, 0xcd, 0xfb);
pub const RED: Color32 = Color32::from_rgb(0xf2, 0x3f, 0x43);
pub const GREEN: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
pub const YELLOW: Color32 = Color32::from_rgb(0xf0, 0xb2, 0x32);
/// Menus and tooltips: darker than every panel, so they read as floating above them.
pub const MENU: Color32 = Color32::from_rgb(0x11, 0x12, 0x14);
pub const MENU_HOVER: Color32 = Color32::from_rgb(0x2a, 0x2c, 0x31);
pub const MENU_BORDER: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
/// Every other row of a list: a shade lighter than the panel under it, enough to follow a row
/// across, not enough to notice.
pub const fn striped(base: Color32) -> Color32 {
    Color32::from_rgb(base.r().saturating_add(4), base.g().saturating_add(4), base.b().saturating_add(5))
}

/// The spacing scale: every gap, margin and padding in the app is one of these.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
}

/// The corner radius scale.
pub mod radius {
    pub const SMALL: u8 = 4;
    pub const MEDIUM: u8 = 8;
    pub const LARGE: u8 = 12;
}

/// The one look of dialogs: the sidebar's color, large corners and room inside.
pub fn dialog() -> egui::Frame {
    egui::Frame::new()
        .fill(SIDEBAR)
        .corner_radius(radius::LARGE)
        .inner_margin(egui::Margin::same(space::XL as i8))
        .stroke(egui::Stroke::new(1.0, MENU_BORDER))
        .shadow(egui::Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(120) })
}

pub fn rgb(color: u32) -> Color32 {
    Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

/// The top and bottom color of a profile: its own two, darkened so the words on them read, or
/// the usual one.
pub fn profile_shades(colors: Option<[u32; 2]>) -> [Color32; 2] {
    match colors {
        Some(colors) => colors.map(|color| Color32::BLACK.lerp_to_gamma(rgb(color), 0.42)),
        None => [RAIL, RAIL],
    }
}

/// A box with round corners that goes from one color at the top to another at the bottom.
pub fn gradient(rect: egui::Rect, radius: u8, [top, bottom]: [Color32; 2]) -> egui::Shape {
    if top == bottom {
        return egui::Shape::rect_filled(rect, radius, top);
    }
    // The corners are two plain strips; the colors change between them.
    let edge = f32::from(radius);
    let (upper, lower) = (rect.top() + edge, (rect.bottom() - edge).max(rect.top() + edge));
    let cap = |top: f32, bottom: f32| egui::Rect::from_min_max(egui::pos2(rect.left(), top), egui::pos2(rect.right(), bottom));
    let mut middle = egui::Mesh::default();
    for (y, color) in [(upper, top), (lower, bottom)] {
        middle.colored_vertex(egui::pos2(rect.left(), y), color);
        middle.colored_vertex(egui::pos2(rect.right(), y), color);
    }
    middle.add_triangle(0, 1, 2);
    middle.add_triangle(1, 2, 3);
    egui::Shape::Vec(vec![
        egui::Shape::rect_filled(cap(rect.top(), upper), egui::CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 }, top),
        egui::Shape::rect_filled(cap(lower, rect.bottom()), egui::CornerRadius { nw: 0, ne: 0, sw: radius, se: radius }, bottom),
        egui::Shape::mesh(middle),
    ])
}

/// The frame of a list that floats over the window, like a menu's.
pub fn menu_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(MENU)
        .corner_radius(radius::MEDIUM)
        .inner_margin(egui::Margin::same(space::S as i8))
        .stroke(egui::Stroke::new(1.0, MENU_BORDER))
        .shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(120) })
}

/// The chat's side margin: the header, the messages and the message box all keep this much room
/// on both sides, so their left and right edges line up.
pub const GUTTER: f32 = space::XL;

pub const BOLD: &str = "bold";

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub const ICONS: &str = "icons";

/// Segoe Fluent Icons glyphs (Windows 11; Segoe MDL2 Assets on Windows 10).
pub mod glyph {
    pub const MIC: &str = "\u{E720}";
    pub const MIC_OFF: &str = "\u{F781}";
    pub const HEADPHONES: &str = "\u{E7F6}";
    pub const PHONE: &str = "\u{E717}";
    pub const HANG_UP: &str = "\u{E778}";
    pub const VIDEO: &str = "\u{E714}";
    pub const PEOPLE: &str = "\u{E716}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const SCREEN: &str = "\u{E7F4}";
    pub const SCREEN_STOP: &str = "\u{E711}";
    pub const MESSAGE: &str = "\u{E8BD}";
    pub const CHECK: &str = "\u{E73E}";
    pub const CLOSE: &str = "\u{E711}";
    pub const MORE: &str = "\u{E712}";
    pub const ADD_FRIEND: &str = "\u{E8FA}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const FOLDER: &str = "\u{E838}";
    pub const RETRY: &str = "\u{E72C}";
    pub const DOCUMENT: &str = "\u{E8A5}";
    /// A music note: the soundboard.
    pub const SOUNDBOARD: &str = "\u{E8D6}";
    pub const EMOJI: &str = "\u{E76E}";
    pub const SPEAKER: &str = "\u{E767}";
    pub const POP_OUT: &str = "\u{E8A7}";
    pub const FULL_SCREEN: &str = "\u{E740}";
    pub const REPLY: &str = "\u{E97A}";
    /// A pencil.
    pub const EDIT: &str = "\u{E70F}";
    /// A trash can.
    pub const DELETE: &str = "\u{E74D}";
}

pub fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windows_fonts = std::path::Path::new("C:\\Windows\\Fonts");
    let mut load = |name: &str, file: &str| -> bool {
        match map_font(&windows_fonts.join(file)) {
            Some(bytes) => {
                fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
                true
            }
            None => false,
        }
    };
    let regular = load("segoe", "segoeui.ttf");
    let semibold = load("segoe-bold", "seguisb.ttf") || load("segoe-bold", "segoeuib.ttf");
    let mono = load("consolas", "consola.ttf");
    // Fallbacks for characters Segoe UI lacks: color emoji, then symbols (arrows, power sign).
    let emoji = load("emoji", "seguiemj.ttf");
    let symbols = load("symbols", "seguisym.ttf");
    let fallbacks: Vec<String> =
        [(emoji, "emoji"), (symbols, "symbols")].iter().filter(|(ok, _)| *ok).map(|(_, name)| (*name).to_owned()).collect();
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(family).or_default().extend(fallbacks.iter().cloned());
    }

    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if regular {
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".to_owned());
    }
    let mut bold_family = proportional.clone();
    if semibold {
        bold_family.insert(0, "segoe-bold".to_owned());
    } else if regular {
        bold_family.insert(0, "segoe".to_owned());
    }
    fonts.families.insert(FontFamily::Name(BOLD.into()), bold_family);
    if mono {
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "consolas".to_owned());
    }
    let icons = map_font(&windows_fonts.join("SegoeIcons.ttf")).or_else(|| map_font(&windows_fonts.join("segmdl2.ttf")));
    if let Some(bytes) = icons {
        fonts.font_data.insert(ICONS.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let mut icon_family: Vec<String> = icons.map(|_| ICONS.to_owned()).into_iter().collect();
    icon_family.extend(proportional);
    fonts.families.insert(FontFamily::Name(ICONS.into()), icon_family);
    // Consolas runs small and sits high next to Segoe UI: a touch bigger and lower, inline code
    // lines up with the words around it.
    if let Some(data) = fonts.font_data.get_mut("consolas") {
        Arc::make_mut(data).tweak = egui::FontTweak { scale: 1.06, y_offset_factor: 0.08, ..Default::default() };
    }
    ctx.set_fonts(fonts);

    ctx.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, FontFamily::Name(BOLD.into()))),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.5, FontFamily::Monospace)),
        ]
        .into();
        let visuals = &mut style.visuals;
        visuals.dark_mode = true;
        visuals.override_text_color = Some(TEXT);
        visuals.panel_fill = CHAT;
        visuals.window_fill = MENU;
        visuals.extreme_bg_color = INPUT;
        visuals.hyperlink_color = LINK;
        visuals.selection.bg_fill = ACCENT.gamma_multiply(0.5);
        visuals.widgets.noninteractive.bg_stroke.color = Color32::from_rgb(0x3f, 0x41, 0x47);
        visuals.widgets.inactive.weak_bg_fill = INPUT;
        visuals.widgets.hovered.weak_bg_fill = SELECTED;
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
        // Menus, combo boxes and tooltips: a dark floating card with room around its items.
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.menu_width = 200.0;
        visuals.menu_corner_radius = egui::CornerRadius::same(radius::MEDIUM);
        visuals.window_corner_radius = egui::CornerRadius::same(radius::MEDIUM);
        visuals.window_stroke = egui::Stroke::new(1.0, MENU_BORDER);
        visuals.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(110) };
        visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(radius::SMALL);
        visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(radius::SMALL);
        visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(radius::SMALL);
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(radius::SMALL);
        visuals.widgets.open.corner_radius = egui::CornerRadius::same(radius::SMALL);
    });
}

/// Maps a system font instead of copying it: the pages stay shared with Windows' file cache and
/// only the glyphs actually drawn are read (the emoji font alone is about 13 MB).
fn map_font(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: system fonts are not modified while the app runs; the map lives until exit.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    Some(&map[..])
}

pub fn role_color(color: u32) -> Option<Color32> {
    (color != 0).then(|| Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8))
}
