//! Processador: gauge e histórico de uso em azul, uso por thread com
//! separação de núcleos P/E e dados do modelo. Temperatura e
//! ventoinha vêm do serviço — com ele parado, só esses campos ficam
//! vazios ("Indisponível"), o resto da tela continua.

use std::time::Instant;

use egui::{Align2, Rect, Sense, Ui, pos2, vec2};

use nc_core::{VALID_CPU_FAN, VALID_CPU_TEMP};

use crate::bus::CmdTx;
use crate::fmt;
use crate::layout;
use crate::state::UiState;
use crate::theme;
use crate::widgets::{self, ChartSeries, GaugeValue};

const ROW_H: f32 = 26.0;

pub fn draw(ui: &mut Ui, st: &mut UiState, _cmd: &CmdTx) {
    let w = ui.available_width();
    let left_w = ((w - layout::GAP) * 0.27).clamp(250.0, 380.0);
    let right_w = w - left_w - layout::GAP;

    let s = layout::gauge_scale(left_w - 2.0 * layout::PAD);
    let gauge_h = 24.0 + layout::gauge_height(s);
    let rows: Vec<(String, String)> = info_rows(st);
    let left_h = layout::PAD + gauge_h + 6.0 + rows.len() as f32 * ROW_H + layout::PAD;

    let threads_h = 30.0 + 18.0 + 8.0 + 130.0 + 22.0 + layout::PAD;
    let hist_h = 250.0;
    let right_h = threads_h + layout::GAP + hist_h;
    let total_h = left_h.max(right_h);

    let (rect, _) = ui.allocate_exact_size(
        vec2(w, total_h.max(ui.clip_rect().height())),
        Sense::hover(),
    );

    // Coluna esquerda: gauge + dados do processador.
    let left = Rect::from_min_size(rect.min, vec2(left_w, left_h));
    widgets::card(&ui.painter_at(left), left);
    let inner = left.shrink2(vec2(layout::PAD, 0.0));
    let gauge_cell = Rect::from_min_size(
        inner.min + vec2(0.0, layout::PAD),
        vec2(inner.width(), gauge_h),
    );
    widgets::gauge(
        ui,
        gauge_cell,
        "Uso total",
        "0",
        "100",
        gauge_uso(st),
        widgets::GaugeKind::Ruim,
    );
    info_list(ui, inner, inner.top() + layout::PAD + gauge_h + 6.0, &rows);

    // Coluna direita: uso por thread em cima, histórico embaixo.
    let rx = rect.left() + left_w + layout::GAP;
    let threads = Rect::from_min_size(pos2(rx, rect.top()), vec2(right_w, threads_h));
    let hist = Rect::from_min_size(
        pos2(rx, rect.top() + threads_h + layout::GAP),
        vec2(right_w, hist_h),
    );
    thread_bars(ui, threads, st);
    widgets::card(&ui.painter_at(hist), hist);
    let ci = hist.shrink(layout::PAD);
    widgets::series_chart(
        ui,
        ci,
        "Histórico de uso",
        &[ChartSeries {
            name: "Uso",
            color: theme::CPU,
            pts: &st.hist_cpu_use,
        }],
        100.0,
        "100 %",
        1.0,
    );
}

fn gauge_uso(st: &UiState) -> GaugeValue {
    match st.local.cpu_usage_pct {
        Some(v) => GaugeValue::Filled {
            frac: v / 100.0,
            text: format!("{}", v.round() as i64),
            unit: "%",
        },
        None => GaugeValue::Text("Indisponível"),
    }
}

/// Linhas "rótulo: valor" do cartão esquerdo (protótipo).
fn info_rows(st: &UiState) -> Vec<(String, String)> {
    let l = &st.local;
    // As listas dão threads: núcleo P tem 2 (hyperthreading), E tem 1.
    let nucleos = match (l.cpu_p_threads.len(), l.cpu_e_threads.len()) {
        (0, 0) => "Indisponível".into(),
        (p, e) => {
            let pc = p.div_ceil(2);
            format!("{} ({}P + {}E)", pc + e, pc, e)
        }
    };
    let threads = if l.cpu_threads_pct.is_empty() {
        "Indisponível".into()
    } else {
        l.cpu_threads_pct.len().to_string()
    };
    let freq = l
        .cpu_freq_mhz
        .iter()
        .max()
        .map(|m| fmt::ghz(*m))
        .unwrap_or_else(|| "Indisponível".into());
    let up = st.service_up(Instant::now());
    let temp = st
        .tele
        .as_ref()
        .filter(|_| up)
        .and_then(|t| (t.valid_mask & VALID_CPU_TEMP != 0).then_some(fmt::temp(t.cpu_temp_mc)))
        .unwrap_or_else(|| "Indisponível".into());
    let fan = st
        .tele
        .as_ref()
        .filter(|_| up)
        .and_then(|t| (t.valid_mask & VALID_CPU_FAN != 0).then_some(fmt::thousands(t.cpu_fan_rpm)))
        .map(|r| format!("{r} RPM"))
        .unwrap_or_else(|| "Indisponível".into());
    vec![
        (
            "Modelo".into(),
            l.cpu_name.clone().unwrap_or_else(|| "Indisponível".into()),
        ),
        ("Núcleos".into(), nucleos),
        ("Threads".into(), threads),
        ("Frequência".into(), freq),
        ("Temperatura".into(), temp),
        ("Ventoinha".into(), fan),
    ]
}

/// Lista rótulo à esquerda, valor à direita — a mesma da Visão geral.
fn info_list(ui: &mut Ui, inner: Rect, top: f32, rows: &[(String, String)]) {
    let p = ui.painter_at(inner);
    for (i, (label, value)) in rows.iter().enumerate() {
        let y = top + i as f32 * ROW_H + (ROW_H - 19.0) / 2.0;
        let resp = ui.interact(
            Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), ROW_H)),
            ui.scope_id().with("cpu-info").with(label.as_str()),
            Sense::hover(),
        );
        let vfont = theme::font(14.0);
        let (vgal, vcut) =
            widgets::ellipsize(&p, value, &vfont, theme::TEXTO, inner.width() * 0.62);
        let vw = vgal.size().x;
        p.galley(pos2(inner.right() - vw, y), vgal, theme::TEXTO);
        if vcut {
            resp.clone().on_hover_text(value);
        }
        let lfont = theme::font(15.0);
        let (lgal, _) =
            widgets::ellipsize(&p, label, &lfont, theme::ROTULO, inner.width() - vw - 16.0);
        p.galley(pos2(inner.left(), y), lgal, theme::ROTULO);
    }
}

/// "0 a 7" ou "0, 2 a 3" — a legenda da separação P/E.
pub fn cpus_range(list: &[u32]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = list[0];
    let mut prev = list[0];
    for &n in &list[1..] {
        if n == prev + 1 {
            prev = n;
            continue;
        }
        parts.push(if start == prev {
            format!("{start}")
        } else {
            format!("{start} a {prev}")
        });
        start = n;
        prev = n;
    }
    parts.push(if start == prev {
        format!("{start}")
    } else {
        format!("{start} a {prev}")
    });
    parts.join(", ")
}

/// Barras verticais por thread, sempre azuis. A legenda separa os
/// núcleos P e E pelas faixas lidas do notebook; sem elas, as barras
/// vêm sem separar.
fn thread_bars(ui: &mut Ui, cell: Rect, st: &UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);
    let p = ui.painter_at(inner);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Uso por thread",
        theme::bold(15.0),
        theme::TEXTO,
    );
    let mut subtitle = Vec::new();
    if !st.local.cpu_p_threads.is_empty() {
        subtitle.push(format!(
            "{}: núcleos P",
            cpus_range(&st.local.cpu_p_threads)
        ));
    }
    if !st.local.cpu_e_threads.is_empty() {
        subtitle.push(format!(
            "{}: núcleos E",
            cpus_range(&st.local.cpu_e_threads)
        ));
    }
    p.text(
        pos2(inner.left() + 150.0, inner.top() + 2.0),
        Align2::LEFT_TOP,
        subtitle.join(", "),
        theme::font(12.0),
        theme::ROTULO,
    );

    let n = st.local.cpu_threads_pct.len();
    let area = Rect::from_min_max(
        pos2(inner.left(), inner.top() + 26.0),
        pos2(inner.right(), inner.bottom() - 22.0),
    );
    if n == 0 {
        p.text(
            area.left_top() + vec2(0.0, 30.0),
            Align2::LEFT_TOP,
            "Indisponível",
            theme::font(14.0),
            theme::ROTULO,
        );
        return;
    }
    let gap = 8.0;
    let col_w = (area.width() - gap * (n as f32 - 1.0)) / n as f32;
    let is_p = |i: u32| st.local.cpu_p_threads.contains(&i);
    let is_e = |i: u32| st.local.cpu_e_threads.contains(&i);
    for i in 0..n as u32 {
        let x = area.left() + i as f32 * (col_w + gap);
        let track = Rect::from_min_size(pos2(x, area.top()), vec2(col_w, area.height()));
        let frac = (st.local.cpu_threads_pct[i as usize] / 100.0).clamp(0.0, 1.0);
        p.rect_filled(track, 4.0, theme::CARD2);
        if frac > 0.0 {
            let fh = (track.height() * frac).max(4.0);
            let fill = Rect::from_min_max(pos2(track.left(), track.bottom() - fh), track.max);
            // P e E em tons de azul; sem listas, todo mundo igual.
            let cor = if is_p(i) || is_e(i) {
                if is_e(i) {
                    theme::CPU.linear_multiply(0.6)
                } else {
                    theme::CPU
                }
            } else {
                theme::CPU
            };
            p.rect_filled(fill.shrink2(vec2(0.0, 0.0)), 4.0, cor);
        }
        // Selo P/E no topo da coluna quando a separação existe.
        let selo = if is_p(i) {
            "P"
        } else if is_e(i) {
            "E"
        } else {
            ""
        };
        if !selo.is_empty() {
            p.text(
                pos2(track.center().x, track.top() + 4.0),
                Align2::CENTER_TOP,
                selo,
                theme::bold(11.0),
                theme::ROTULO,
            );
        }
        p.text(
            pos2(track.center().x, track.bottom() + 4.0),
            Align2::CENTER_TOP,
            i.to_string(),
            theme::font(11.0),
            theme::ROTULO,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faixa_de_nucleos() {
        assert_eq!(cpus_range(&[0, 1, 2, 3, 4, 5, 6, 7]), "0 a 7");
        assert_eq!(cpus_range(&[8, 9, 10, 11]), "8 a 11");
        assert_eq!(cpus_range(&[0, 2, 3]), "0, 2 a 3");
        assert_eq!(cpus_range(&[4]), "4");
        assert_eq!(cpus_range(&[]), "");
    }
}
