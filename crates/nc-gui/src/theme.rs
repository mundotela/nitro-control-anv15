//! Tema da janela: paleta de docs/DESIGN.md e fontes embutidas.

use egui::epaint::text::{FontFamily, FontId};
use egui::{Color32, Context, FontData, FontDefinitions};

pub const FUNDO: Color32 = Color32::from_rgb(0x06, 0x09, 0x0f);
pub const LATERAL: Color32 = Color32::from_rgb(0x09, 0x0c, 0x15);
pub const CARD: Color32 = Color32::from_rgb(0x0c, 0x0f, 0x1a);
pub const CARD2: Color32 = Color32::from_rgb(0x12, 0x17, 0x28);
pub const BORDA: Color32 = Color32::from_rgb(0x1d, 0x23, 0x38);
pub const TRILHO: Color32 = Color32::from_rgb(0x20, 0x24, 0x3a);
pub const SELECIONADO: Color32 = Color32::from_rgb(0x15, 0x1c, 0x38);
pub const TEXTO: Color32 = Color32::from_rgb(0xf2, 0xf4, 0xff);
pub const TEXTO2: Color32 = Color32::from_rgb(0xb9, 0xc0, 0xe0);
pub const ROTULO: Color32 = Color32::from_rgb(0x8d, 0x97, 0xc6);
pub const DESTAQUE: Color32 = Color32::from_rgb(0x8a, 0x9b, 0xff);
pub const OK: Color32 = Color32::from_rgb(0x4f, 0xce, 0x5d);
pub const AVISO: Color32 = Color32::from_rgb(0xf2, 0xa8, 0x3b);
pub const CRITICO: Color32 = Color32::from_rgb(0xf0, 0x52, 0x4b);
pub const CPU: Color32 = Color32::from_rgb(0x39, 0x87, 0xe5);
pub const GPU: Color32 = Color32::from_rgb(0xd9, 0x59, 0x26);
pub const FAM_BOLD: &str = "bold";

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAM_BOLD.into()))
}

/// Cor de barra por porcentagem de uso: verde <75, aviso 75-89, crítico 90+.
pub const fn bar_color(pct: f32) -> Color32 {
    if pct >= 90.0 {
        CRITICO
    } else if pct >= 75.0 {
        AVISO
    } else {
        OK
    }
}

pub fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "NotoSans".into(),
        FontData::from_static(include_bytes!("../fonts/NotoSans-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "NotoSans-Bold".into(),
        FontData::from_static(include_bytes!("../fonts/NotoSans-Bold.ttf")).into(),
    );
    fonts.font_data.insert(
        "NotoSansMono".into(),
        FontData::from_static(include_bytes!("../fonts/NotoSansMono-Regular.ttf")).into(),
    );
    if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
        fam.insert(0, "NotoSans".into());
    }
    if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
        fam.insert(0, "NotoSansMono".into());
    }
    fonts.families.insert(
        FontFamily::Name(FAM_BOLD.into()),
        vec!["NotoSans-Bold".into(), "NotoSans".into()],
    );
    ctx.set_fonts(fonts);

    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals.panel_fill = FUNDO;
        style.visuals.window_fill = FUNDO;
        style.visuals.extreme_bg_color = CARD;
        style.visuals.override_text_color = Some(TEXTO);
        style.visuals.widgets.noninteractive.fg_stroke.color = TEXTO2;
        style.visuals.widgets.inactive.bg_fill = CARD2;
        style.visuals.widgets.inactive.fg_stroke.color = TEXTO;
        style.visuals.widgets.hovered.bg_fill = CARD2;
        style.visuals.widgets.hovered.fg_stroke.color = TEXTO;
        style.visuals.widgets.active.bg_fill = SELECIONADO;
        style.visuals.widgets.active.fg_stroke.color = TEXTO;
        style.visuals.selection.bg_fill = SELECIONADO;
    });
    ctx.set_theme(egui::Theme::Dark);
}
