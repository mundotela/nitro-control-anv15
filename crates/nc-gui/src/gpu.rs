//! Placa de vídeo: quatro gauges (uso, VRAM, temperatura, potência),
//! dados da placa, histórico com abas e processos. A NVML alimenta
//! quase tudo — com a placa em repouso, "Em repouso" nos campos que
//! mudam e nome/driver/VRAM total que já foram lidos continuam.
//! Temperatura e ventoinha vêm do serviço.

use std::time::Instant;

use egui::{Align2, Rect, Sense, Ui, pos2, vec2};

use nc_core::{VALID_GPU_FAN, VALID_GPU_TEMP};

use crate::bus::CmdTx;
use crate::fmt;
use crate::layout::{self, Cell};
use crate::state::{GpuState, UiState};
use crate::theme;
use crate::widgets::{self, ChartSeries, GaugeValue, TableRow};

const TEMP_MIN: f32 = 20.0;
const TEMP_MAX: f32 = 100.0;
const ROW_H: f32 = 26.0;
const TABS: [&str; 4] = ["Uso", "VRAM", "Temperatura", "Potência"];

pub fn draw(ui: &mut Ui, st: &mut UiState, _cmd: &CmdTx) {
    let w = ui.available_width();

    // Quatro gauges como na Visão geral.
    let cells = layout::columns(0.0, w, 4, layout::GAP_BAR_X);
    let s = layout::gauge_scale(cells.first().map(|c| c.w).unwrap_or(w));
    let gauges_h = 24.0 + layout::gauge_height(s);

    let left_w = ((w - layout::GAP) * 0.28).clamp(284.0, 380.0);
    let right_w = w - left_w - layout::GAP;
    let card_h = 300.0;
    let procs_h = 60.0 + widgets::table_height(st.local.nvidia.procs.len().max(1)) + layout::PAD;
    let total_h = gauges_h + layout::GAP + card_h + layout::GAP + procs_h + 8.0;

    let (rect, _) = ui.allocate_exact_size(
        vec2(w, total_h.max(ui.clip_rect().height())),
        Sense::hover(),
    );
    let origin = rect.min;
    let at = |c: &Cell| Rect::from_min_size(origin + vec2(c.x, c.y), vec2(c.w, gauges_h));
    for (cell, spec) in cells.iter().zip(gauges(st)) {
        widgets::gauge(ui, at(cell), spec.0, spec.1, &spec.2, spec.3, spec.4);
    }

    let left = Rect::from_min_size(
        origin + vec2(0.0, gauges_h + layout::GAP),
        vec2(left_w, card_h),
    );
    let right = Rect::from_min_size(
        origin + vec2(left_w + layout::GAP, gauges_h + layout::GAP),
        vec2(right_w, card_h),
    );
    info_card(ui, left, st);
    history_card(ui, right, st);

    let procs = Rect::from_min_size(
        origin + vec2(0.0, gauges_h + layout::GAP + card_h + layout::GAP),
        vec2(w, procs_h),
    );
    procs_card(ui, procs, st);
}

#[allow(clippy::type_complexity)]
fn gauges(
    st: &UiState,
) -> Vec<(
    &'static str,
    &'static str,
    String,
    GaugeValue,
    widgets::GaugeKind,
)> {
    let n = &st.local.nvidia;
    let sleeping = n.state == GpuState::Sleeping;
    let repouso = || GaugeValue::Text("Em repouso");
    let vram_max_gb = n
        .vram_total_bytes
        .map(|b| ((b as f64 / 1_073_741_824.0).ceil() as i64).to_string())
        // Ainda não lida: sem inventar o fim da escala.
        .unwrap_or_else(|| "—".into());
    let power_max = n.power_scale_w();

    vec![
        (
            "Uso",
            "0",
            "100".into(),
            if sleeping {
                repouso()
            } else {
                match n.usage_pct {
                    Some(v) => GaugeValue::Filled {
                        frac: v / 100.0,
                        text: format!("{}", v.round() as i64),
                        unit: "%",
                    },
                    None => GaugeValue::Text(n.sem_valor()),
                }
            },
            widgets::GaugeKind::Ruim,
        ),
        (
            "VRAM ocupada",
            "0",
            vram_max_gb,
            if sleeping {
                repouso()
            } else {
                match (n.vram_used_bytes, n.vram_total_bytes) {
                    (Some(u), Some(t)) if t > 0 => GaugeValue::Filled {
                        frac: u as f32 / t as f32,
                        text: format!("{:.2}", u as f64 / 1_073_741_824.0).replace('.', ","),
                        unit: "GB",
                    },
                    _ => GaugeValue::Text(n.sem_valor()),
                }
            },
            widgets::GaugeKind::Ruim,
        ),
        (
            "Temperatura",
            "20",
            "100".into(),
            if sleeping {
                repouso()
            } else {
                let t = st
                    .tele
                    .as_ref()
                    .filter(|_| st.service_up(Instant::now()))
                    .and_then(|t| (t.valid_mask & VALID_GPU_TEMP != 0).then_some(t.gpu_temp_mc));
                match t {
                    Some(t) => GaugeValue::Filled {
                        frac: (t as f32 / 1000.0 - TEMP_MIN) / (TEMP_MAX - TEMP_MIN),
                        text: ((t as f32 / 1000.0).round() as i64).to_string(),
                        unit: "°C",
                    },
                    None => GaugeValue::Text("Indisponível"),
                }
            },
            widgets::GaugeKind::Ruim,
        ),
        (
            "Potência",
            "0",
            format!("{}", power_max.round() as i64),
            if sleeping {
                repouso()
            } else {
                match n.power_mw {
                    Some(mw) => GaugeValue::Filled {
                        frac: mw as f32 / 1000.0 / power_max,
                        text: (mw / 1000).to_string(),
                        unit: "W",
                    },
                    None => GaugeValue::Text(n.sem_valor()),
                }
            },
            widgets::GaugeKind::Ruim,
        ),
    ]
}

/// Cartão da esquerda: nome da placa em destaque e os campos.
fn info_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);
    let p = ui.painter_at(inner);
    let n = &st.local.nvidia;

    let nome = n
        .name
        .as_deref()
        .map(short_name)
        .unwrap_or("Placa NVIDIA")
        .to_string();
    let (gal, cut) = widgets::ellipsize(&p, &nome, &theme::bold(16.0), theme::TEXTO, inner.width());
    p.galley(inner.left_top(), gal, theme::TEXTO);
    if cut {
        let r = Rect::from_min_size(inner.left_top(), vec2(inner.width(), 20.0));
        ui.interact(r, ui.scope_id().with("gpu-name"), Sense::hover())
            .on_hover_text(nome);
    }

    let up = st.service_up(Instant::now());
    let fan = st
        .tele
        .as_ref()
        .filter(|_| up)
        .and_then(|t| (t.valid_mask & VALID_GPU_FAN != 0).then_some(t.gpu_fan_rpm))
        .map(|r| format!("{} RPM", fmt::thousands(r)))
        .unwrap_or_else(|| "Indisponível".into());

    let sleeping = n.state == GpuState::Sleeping;
    let rep = || "Em repouso".to_string();
    let ind = || n.sem_valor().to_string();
    let campo = |v: Option<String>| -> String {
        if sleeping {
            rep()
        } else {
            v.unwrap_or_else(ind)
        }
    };
    let vram_livre = match (n.vram_used_bytes, n.vram_total_bytes) {
        (Some(u), Some(t)) => campo(Some(fmt::gb(t.saturating_sub(u)))),
        _ => campo(None),
    };
    let rows: Vec<(String, String)> = vec![
        ("VRAM ocupada".into(), campo(n.vram_used_bytes.map(fmt::gb))),
        ("VRAM livre".into(), vram_livre),
        (
            "Atividade da memória".into(),
            campo(n.mem_activity_pct.map(|v| format!("{}%", v.round() as i64))),
        ),
        ("Clock da GPU".into(), campo(n.gpu_clock_mhz.map(fmt::mhz))),
        (
            "Clock da memória".into(),
            campo(n.mem_clock_mhz.map(fmt::mhz)),
        ),
        ("Ventoinha".into(), fan),
        (
            "Driver".into(),
            n.driver.clone().unwrap_or_else(|| campo(None)),
        ),
    ];
    let top = inner.top() + 26.0;
    for (i, (label, value)) in rows.iter().enumerate() {
        let y = top + i as f32 * ROW_H + (ROW_H - 19.0) / 2.0;
        let vfont = theme::font(14.0);
        let (vgal, vcut) = widgets::ellipsize(&p, value, &vfont, theme::TEXTO, inner.width() * 0.5);
        let vw = vgal.size().x;
        p.galley(pos2(inner.right() - vw, y), vgal, theme::TEXTO);
        if vcut {
            let r = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 20.0));
            ui.interact(r, ui.scope_id().with("gpu-v").with(i), Sense::hover())
                .on_hover_text(value);
        }
        let lfont = theme::font(14.0);
        let (lgal, _) =
            widgets::ellipsize(&p, label, &lfont, theme::ROTULO, inner.width() - vw - 16.0);
        p.galley(pos2(inner.left(), y), lgal, theme::ROTULO);
    }
}

/// "NVIDIA GeForce RTX 3050 6GB Laptop GPU" → "RTX 3050 6GB Laptop GPU":
/// o começo é igual em toda placa e empurrava o modelo para fora.
pub fn short_name(s: &str) -> &str {
    let s = s.strip_prefix("NVIDIA ").unwrap_or(s);
    s.strip_prefix("GeForce ").unwrap_or(s)
}

/// Cartão da direita: abas Uso | VRAM | Temperatura | Potência.
fn history_card(ui: &mut Ui, cell: Rect, st: &mut UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);

    let tab_rect = Rect::from_min_size(inner.left_top(), vec2(inner.width(), 34.0));
    if let Some(label) = widgets::segmented(
        ui,
        tab_rect,
        &TABS.map(|t| (t, true)),
        Some(TABS[st.gpu_tab.min(TABS.len() - 1)]),
        "",
        false,
    ) {
        st.gpu_tab = TABS.iter().position(|t| *t == label).unwrap_or(0);
    }

    let n = &st.local.nvidia;
    let vram_gb = (n.vram_total_bytes.unwrap_or(0) as f64 / 1_073_741_824.0).ceil() as f32;
    let chart = Rect::from_min_max(pos2(inner.left(), inner.top() + 44.0), inner.max);
    match st.gpu_tab {
        0 => widgets::series_chart(
            ui,
            chart,
            "",
            &[
                ChartSeries {
                    name: "Uso da GPU",
                    color: theme::GPU,
                    pts: &st.hist_gpu_use,
                },
                ChartSeries {
                    name: "Atividade da memória",
                    color: theme::OK,
                    pts: &st.hist_gpu_mem,
                },
            ],
            100.0,
            "100 %",
            1.0,
        ),
        1 => widgets::series_chart(
            ui,
            chart,
            "",
            &[ChartSeries {
                name: "VRAM ocupada",
                color: theme::GPU,
                pts: &st.hist_vram_gb,
            }],
            vram_gb.max(1.0),
            &format!("{} GB", vram_gb.max(1.0) as i64),
            1.0,
        ),
        2 => {
            // A temperatura vem do serviço — a mesma série da Visão
            // geral, filtrada para a GPU.
            let pts: Vec<(Instant, Option<f32>)> =
                st.history.iter().map(|h| (h.at, h.gpu_c)).collect();
            let pts: std::collections::VecDeque<_> = pts.into();
            widgets::series_chart(
                ui,
                chart,
                "",
                &[ChartSeries {
                    name: "Temperatura",
                    color: theme::GPU,
                    pts: &pts,
                }],
                100.0,
                "100 °C",
                1.0,
            );
        }
        _ => {
            let max_w = n.power_scale_w();
            widgets::series_chart(
                ui,
                chart,
                "",
                &[ChartSeries {
                    name: "Potência",
                    color: theme::GPU,
                    pts: &st.hist_gpu_w,
                }],
                max_w,
                &format!("{} W", max_w.round() as i64),
                1.0,
            );
        }
    }
}

/// Cartão de baixo: processos usando a placa.
fn procs_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);
    ui.painter_at(inner).text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Processos usando a GPU",
        theme::bold(15.0),
        theme::TEXTO,
    );

    let tbody = Rect::from_min_max(pos2(inner.left(), inner.top() + 26.0), inner.max);
    let n = &st.local.nvidia;
    let rows: Vec<TableRow> = n
        .procs
        .iter()
        .map(|p| TableRow {
            cells: vec![
                p.name.clone().unwrap_or_else(|| "Indisponível".into()),
                p.pid.to_string(),
                p.ty.label().into(),
                p.vram_bytes
                    .map(fmt::gb)
                    .unwrap_or_else(|| "não disponível".into()),
            ],
        })
        .collect();
    let empty = match n.state {
        GpuState::Sleeping => "A placa está em repouso",
        _ if n.reading => "Lendo…",
        _ if n.usage_pct.is_none() && n.vram_used_bytes.is_none() => "Indisponível",
        _ => "Nenhum processo usando a placa",
    };
    widgets::table(
        ui,
        tbody,
        &[
            ("Nome", 0.50, false),
            ("PID", 0.15, false),
            ("Tipo", 0.20, false),
            ("VRAM", 0.15, true),
        ],
        &rows,
        empty,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nome_curto_da_placa() {
        assert_eq!(
            short_name("NVIDIA GeForce RTX 3050 6GB Laptop GPU"),
            "RTX 3050 6GB Laptop GPU"
        );
        assert_eq!(short_name("Outra"), "Outra");
    }
}
