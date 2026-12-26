//! Tela Teclado (M4): ilustração do teclado (sem fingir a luz acesa)
//! e o cartão "Iluminação branca". O driver não oferece controle de
//! brilho neste modelo (armadilha do ARQUITETURA): no lugar dos itens
//! "Luz" e "Brilho", uma nota indica Fn+F11. O que sobra de verdade é
//! "Apagar após 30 segundos sem uso" — `backlight_timeout` pelo serviço.

use std::time::Instant;

use egui::{Align2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::bus::{BusCmd, CmdTx};
use crate::layout;
use crate::state::UiState;
use crate::theme;
use crate::widgets;

fn stack(ui: &mut Ui, h: f32) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    ui.add_space(layout::GAP);
    r
}

pub fn draw(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx) {
    // Mesma proporção do protótipo (980 x 332), com teto de altura.
    let kb_h = (ui.available_width() - 2.0 * layout::PAD).min(980.0) * 332.0 / 980.0;
    let kb = stack(ui, kb_h + 2.0 * layout::PAD);
    let luz = stack(ui, 150.0);
    ilustracao(ui, kb);
    luz_card(ui, luz, st, cmd);
}

/// Largura de cada tecla por fileira, em unidades de tecla (protótipo).
const FILEIRAS: [&[f32]; 6] = [
    &[1.0; 17],
    &[
        1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 1.0,
    ],
    &[
        1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5, 1.0, 1.0, 1.0,
    ],
    &[
        1.75, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.25, 1.0, 1.0, 1.0,
    ],
    &[
        2.25, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.75, 1.0, 1.0, 1.0, 1.0,
    ],
    &[
        1.25, 1.0, 1.0, 1.25, 5.5, 1.25, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.75,
    ],
];
/// Letras de cada fileira, a partir da segunda tecla.
const LETRAS: [&str; 6] = [
    "",
    "1234567890-=",
    "QWERTYUIOP",
    "ASDFGHJKLÇ",
    "ZXCVBNM,.;",
    "",
];

/// O teclado do protótipo como ilustração (DESIGN: sem fingir a luz
/// acesa): traço fino e letras apagadas.
fn ilustracao(ui: &mut Ui, cell: Rect) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    let w = inner.width().min(inner.height() * 980.0 / 332.0);
    let s = w / 980.0;
    let corpo = Rect::from_center_size(inner.center(), vec2(w, 332.0 * s));
    p.rect(
        corpo.shrink(2.0),
        12.0 * s,
        theme::CARD2.linear_multiply(0.5),
        Stroke::new(1.0, theme::BORDA),
        StrokeKind::Inside,
    );
    for (r, larguras) in FILEIRAS.iter().enumerate() {
        let k = 940.0 / larguras.iter().sum::<f32>();
        let mut x = 20.0;
        for (i, lw) in larguras.iter().enumerate() {
            let tecla = Rect::from_min_size(
                corpo.min + vec2((x + 2.0) * s, (18.0 + r as f32 * 50.0) * s),
                vec2((lw * k - 5.0) * s, 44.0 * s),
            );
            p.rect_stroke(
                tecla,
                6.0 * s,
                Stroke::new(1.0, theme::TRILHO),
                StrokeKind::Inside,
            );
            let letra = i.checked_sub(1).and_then(|n| LETRAS[r].chars().nth(n));
            match letra {
                Some(c) => {
                    p.text(
                        tecla.center(),
                        Align2::CENTER_CENTER,
                        c,
                        theme::font(15.0 * s.max(0.7)),
                        theme::ROTULO,
                    );
                }
                None => {
                    let c = tecla.center();
                    p.line_segment(
                        [c - vec2(7.0 * s, 0.0), c + vec2(7.0 * s, 0.0)],
                        Stroke::new(1.0, theme::ROTULO.linear_multiply(0.5)),
                    );
                }
            }
            x += lw * k;
        }
    }
}

fn luz_card(ui: &mut Ui, cell: Rect, st: &mut UiState, cmd: &CmdTx) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Iluminação branca",
        theme::bold(16.0),
        theme::TEXTO,
    );

    // Sem controle de brilho no driver: a nota ocupa o lugar dos itens
    // "Luz do teclado" e "Brilho" (DESIGN).
    p.text(
        pos2(inner.left(), inner.top() + 28.0),
        Align2::LEFT_TOP,
        "O brilho muda por Fn+F11, que alterna entre desligado e dois níveis.",
        theme::font(13.0),
        theme::ROTULO,
    );

    let up = st.service_up(Instant::now());
    let dev = st.devices.as_ref();
    let on = dev.and_then(|d| {
        d.keyboard_timeout
            .known
            .then_some(d.keyboard_timeout.value == 1)
    });
    let desc = if dev.is_some_and(|d| !d.keyboard_timeout.known) {
        "Não foi possível ler. Escolher um valor continua possível."
    } else {
        "Volta a acender ao tocar em qualquer tecla."
    };
    let row = Rect::from_min_size(
        pos2(inner.left(), inner.bottom() - 44.0),
        vec2(inner.width(), 44.0),
    );
    let ctrl = widgets::setting_row(ui, row, "Apagar após 30 segundos sem uso", desc, 44.0);
    let tr = Rect::from_center_size(ctrl.center(), vec2(44.0, 24.0));
    if widgets::toggle(ui, tr, on, up, "kbd_timeout") {
        st.refused = None;
        let _ = cmd.send(BusCmd::SetKeyboardTimeout(!on.unwrap_or(false)));
    }
}
