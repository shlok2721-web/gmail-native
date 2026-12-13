//! Look and feel: Gmail-like colours in light and dark, one icon font, optional system fonts
//! as a fallback for scripts egui's built-in fonts do not cover (CJK, Arabic, ...).

use egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    ThemePreference,
};

use crate::config::ColorSchemePref;

use super::palette;

// Colours come from `ui-colors.toml` (see `palette`), one set per theme. These accessors
// return the colour of the theme currently showing.
pub fn accent() -> Color32 {
    palette::active().accent.color()
}

/// Halo around the inbox category tabs.
pub fn glow() -> Color32 {
    palette::active().glow.color()
}

pub fn unread_dot() -> Color32 {
    palette::active().unread_dot.color()
}

pub fn star_color() -> Color32 {
    palette::active().star.color()
}

/// Call once per frame, before drawing: records the active theme and picks up edits to
/// `ui-colors.toml` made while the app is running.
pub fn begin_frame(ctx: &Context, dark: bool) {
    palette::set_dark(dark);
    if palette::reload_if_changed() {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let colors = palette::palette_for(matches!(theme, egui::Theme::Dark));
            ctx.style_mut_of(theme, |style| apply_palette(style, &colors));
        }
        ctx.request_repaint();
    }
    // The file is polled, so keep a slow tick going even when the window is idle.
    ctx.request_repaint_after(std::time::Duration::from_secs(2));
}

fn apply_palette(style: &mut egui::Style, colors: &palette::Palette) {
    style.visuals.panel_fill = colors.panel.color();
    style.visuals.window_fill = colors.window.color();
    style.visuals.hyperlink_color = colors.link.color();
    style.visuals.selection.bg_fill = colors.accent.color().gamma_multiply(0.55);
}

/// Horizontal breathing room used consistently around the header, sidebar and the main
/// content panel, so none of them feels glued to the window edge.
pub const PANEL_MARGIN: i8 = 20;

pub fn apply_color_scheme(ctx: &Context, pref: ColorSchemePref) {
    ctx.set_theme(match pref {
        ColorSchemePref::System => ThemePreference::System,
        ColorSchemePref::Light => ThemePreference::Light,
        ColorSchemePref::Dark => ThemePreference::Dark,
    });
}

/// Name of the font family used for bold runs in mail.
const BOLD_FAMILY: &str = "mail-bold";

pub fn bold_family() -> FontFamily {
    FontFamily::Name(BOLD_FAMILY.into())
}

/// Registers the bold family: a system bold font first when one can be found, then the normal
/// proportional fonts (so missing glyphs still draw). Without a bold font it simply looks
/// regular; nothing breaks.
fn add_bold_family(fonts: &mut FontDefinitions) {
    let mut list = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for path in bold_font_candidates() {
        if let Some(bytes) = read_font(&path) {
            let name = "system-bold".to_owned();
            fonts.font_data.insert(
                name.clone(),
                std::sync::Arc::new(FontData::from_owned(bytes)),
            );
            list.insert(0, name);
            break;
        }
    }
    fonts.families.insert(bold_family(), list);
}

/// Fonts larger than this are ignored (a full CJK collection can be tens of megabytes).
const MAX_FONT_BYTES: u64 = 48 * 1024 * 1024;

fn read_font(path: &std::path::Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FONT_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

#[cfg(windows)]
fn bold_font_candidates() -> Vec<std::path::PathBuf> {
    [
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
    ]
    .into_iter()
    .map(Into::into)
    .collect()
}

#[cfg(target_os = "macos")]
fn bold_font_candidates() -> Vec<std::path::PathBuf> {
    ["/System/Library/Fonts/Supplemental/Arial Bold.ttf"]
        .into_iter()
        .map(Into::into)
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn bold_font_candidates() -> Vec<std::path::PathBuf> {
    find_unix_fonts(&[
        "DejaVuSans-Bold.ttf",
        "LiberationSans-Bold.ttf",
        "NotoSans-Bold.ttf",
        "Cantarell-Bold.otf",
        "Roboto-Bold.ttf",
        "Ubuntu-B.ttf",
    ])
}

/// Finds fonts by file name wherever a Linux/BSD distribution keeps them: the usual system
/// directories (Debian, Fedora, Arch, openSUSE, Alpine), `/usr/local`, the NixOS system
/// profile, Flatpak host fonts and the user's own font directories. The search is bounded
/// (depth and entry count) and returns matches in the order the names were given.
#[cfg(all(unix, not(target_os = "macos")))]
fn find_unix_fonts(names: &[&str]) -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;

    let mut roots: Vec<PathBuf> = [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/run/current-system/sw/share/X11/fonts",
        "/run/host/fonts",
        "/run/host/local-fonts",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    if let Some(data) = dirs::data_dir() {
        roots.insert(0, data.join("fonts"));
    }
    if let Some(home) = dirs::home_dir() {
        roots.insert(1, home.join(".fonts"));
    }

    let mut found: Vec<Option<PathBuf>> = vec![None; names.len()];
    let mut budget = 30_000usize; // directory entries looked at in total
    let mut stack: Vec<(PathBuf, u8)> = roots.into_iter().rev().map(|r| (r, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if budget == 0 {
                return found.into_iter().flatten().collect();
            }
            budget -= 1;
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < 5 {
                    stack.push((path, depth + 1));
                }
            } else if let Some(file) = path.file_name().and_then(|f| f.to_str()) {
                if let Some(slot) = names.iter().position(|n| n.eq_ignore_ascii_case(file)) {
                    if found[slot].is_none() {
                        found[slot] = Some(path);
                    }
                }
            }
        }
        if found.iter().all(Option::is_some) {
            break;
        }
    }
    found.into_iter().flatten().collect()
}

pub fn install(ctx: &Context) {
    palette::init();
    let mut fonts = FontDefinitions::default();
    super::icons::install(&mut fonts);
    add_system_fallbacks(&mut fonts);
    add_bold_family(&mut fonts);
    ctx.set_fonts(fonts);

    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            // Default egui sizing (≈14px body text, 8px spacing) reads as cramped and tiny on
            // a modern desktop display. Scale everything up a notch for a roomier, easier to
            // read layout closer to a native app than a dense web page.
            style.text_styles = [
                (TextStyle::Heading, FontId::proportional(24.0)),
                (TextStyle::Body, FontId::proportional(15.5)),
                (TextStyle::Monospace, FontId::monospace(14.5)),
                (TextStyle::Button, FontId::proportional(15.5)),
                (TextStyle::Small, FontId::proportional(13.0)),
            ]
            .into();
            style.spacing.item_spacing = egui::vec2(10.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            style.spacing.interact_size.y = 28.0;
            style.spacing.icon_width = 18.0;
            style.spacing.icon_width_inner = 10.0;
            style.spacing.scroll.bar_width = 10.0;
            style.visuals.window_corner_radius = 12.0.into();
            style.visuals.menu_corner_radius = 10.0.into();
            for widget in [
                &mut style.visuals.widgets.noninteractive,
                &mut style.visuals.widgets.inactive,
                &mut style.visuals.widgets.hovered,
                &mut style.visuals.widgets.active,
                &mut style.visuals.widgets.open,
            ] {
                widget.corner_radius = 8.0.into();
            }
            style.visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            apply_palette(
                style,
                &palette::palette_for(matches!(theme, egui::Theme::Dark)),
            );
            // Smooth, quick transitions so hover/selection states fade instead of snapping,
            // which is a big part of what makes an immediate-mode UI feel "native".
            style.animation_time = 0.12;
        });
    }
}

/// The frame used for the header, sidebar and content panels: the panel's normal background,
/// but with generous margins instead of egui's default 8px so content never touches the
/// window edge.
pub fn panel_frame(style: &egui::Style, margin: egui::Margin) -> egui::Frame {
    egui::Frame::new()
        .inner_margin(margin)
        .fill(style.visuals.panel_fill)
}

/// Appends a few widely installed OS fonts after egui's own, only if they exist, so
/// non-Latin mail is readable without shipping any font data in the executable.
fn add_system_fallbacks(fonts: &mut FontDefinitions) {
    for (index, path) in fallback_font_candidates().iter().enumerate() {
        let Some(bytes) = read_font(path) else {
            continue;
        };
        let name = format!("system-fallback-{index}");
        fonts.font_data.insert(
            name.clone(),
            std::sync::Arc::new(FontData::from_owned(bytes)),
        );
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.push(name.clone());
            }
        }
    }
}

#[cfg(windows)]
fn fallback_font_candidates() -> Vec<std::path::PathBuf> {
    [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\YuGothR.ttc",
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\seguisym.ttf",
    ]
    .into_iter()
    .map(Into::into)
    .collect()
}

#[cfg(target_os = "macos")]
fn fallback_font_candidates() -> Vec<std::path::PathBuf> {
    [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ]
    .into_iter()
    .map(Into::into)
    .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn fallback_font_candidates() -> Vec<std::path::PathBuf> {
    find_unix_fonts(&[
        "NotoSansCJK-Regular.ttc",
        "NotoSansCJKsc-Regular.otf",
        "NotoSans-Regular.ttf",
        "DejaVuSans.ttf",
        "FreeSans.ttf",
        "unifont.otf",
    ])
}

/// A stable pastel colour for an avatar, from the sender's address.
pub fn avatar_color(seed: &str) -> Color32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in seed.to_lowercase().bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    const PALETTE: [Color32; 8] = [
        Color32::from_rgb(0xd9, 0x3f, 0x3f),
        Color32::from_rgb(0xe0, 0x7a, 0x1f),
        Color32::from_rgb(0xc9, 0x9a, 0x06),
        Color32::from_rgb(0x2e, 0x9e, 0x5b),
        Color32::from_rgb(0x1a, 0x9a, 0x9a),
        Color32::from_rgb(0x1a, 0x73, 0xe8),
        Color32::from_rgb(0x7b, 0x4d, 0xd1),
        Color32::from_rgb(0xc2, 0x3b, 0x8a),
    ];
    PALETTE[(hash as usize) % PALETTE.len()]
}
