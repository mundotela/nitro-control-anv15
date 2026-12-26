//! Visão geral: 4 gauges, presets (desativados na M2), 6 barras,
//! dados do notebook e histórico de temperatura. Só dados reais;
//! sem leitura, "Indisponível" — nunca número simulado.
//!
//! O layout vem de `layout::plan`: uma única largura de conteúdo,
//! já descontada de margem e rolagem, e todas as linhas terminam na
//! mesma borda direita.

use std::time::Instant;

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use nc_core::{VALID_CPU_FAN, VALID_CPU_TEMP, VALID_GPU_FAN, VALID_GPU_TEMP};

use crate::bus::{BusCmd, CmdTx};
use crate::fmt;
use crate::layout::{self, Cell, Plan};
use crate::state::{GpuState, UiState};
use crate::theme;
use crate::widgets::{self, GaugeValue};

const TEMP_MIN: f32 = 20.0;
const TEMP_MAX: f32 = 100.0;
const FAN_MAX: f32 = 8_500.0;

const PRESETS: &[(&str, &str)] = &[
    ("Automático", "Controle do próprio notebook"),
    ("Silencioso", "Menos ruído, aquece mais"),
    ("Equilibrado", "Para o dia a dia"),
    ("Jogo", "Resfria antes de esquentar"),
    ("Máximo", "Tudo em 100%"),
];

pub fn draw(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx) {
    // Largura única de conteúdo: dentro da área de rolagem ela já vem
    // descontada da barra; a altura visível é a do recorte (viewport).
    let w = ui.available_width();
    let visible_h = ui.clip_rect().height();
    let presets_h = presets_height(ui, w);
    let p = layout::plan(w, visible_h, presets_h);

    // Uma única faixa de conteúdo; quando não cabe, a área rola.
    let (rect, _) = ui.allocate_exact_size(vec2(w, p.needed_h.max(visible_h)), Sense::hover());
    let at = |c: Cell| Rect::from_min_size(rect.min + vec2(c.x, c.y), vec2(c.w, c.h));

    gauges(ui, st, &p, at);
    presets(ui, st, cmd, &p, at);
    bars(ui, st, &p, at);
    bottom(ui, st, &p, at);
}

fn gauges(ui: &mut Ui, st: &UiState, p: &Plan, at: impl Fn(Cell) -> Rect) {
    // Serviço parado ou vencido: telemetria não vale mais — nada de
    // número antigo parecendo atual.
    let t = st.tele.as_ref().filter(|_| st.service_up(Instant::now()));
    let cpu_temp = t.and_then(|t| (t.valid_mask & VALID_CPU_TEMP != 0).then_some(t.cpu_temp_mc));
    let gpu_temp = t.and_then(|t| (t.valid_mask & VALID_GPU_TEMP != 0).then_some(t.gpu_temp_mc));
    let cpu_fan = t.and_then(|t| (t.valid_mask & VALID_CPU_FAN != 0).then_some(t.cpu_fan_rpm));
    let gpu_fan = t.and_then(|t| (t.valid_mask & VALID_GPU_FAN != 0).then_some(t.gpu_fan_rpm));

    let ordem: [(&str, &str, &str, GaugeValue, widgets::GaugeKind); 4] = [
        (
            "Temperatura da CPU",
            "20",
            "100",
            gauge_temp(cpu_temp),
            widgets::GaugeKind::Ruim,
        ),
        (
            "Temperatura da GPU",
            "20",
            "100",
            gauge_temp_gpu(gpu_temp, st),
            widgets::GaugeKind::Ruim,
        ),
        (
            "Ventoinha da CPU",
            "0",
            "8.500",
            gauge_fan(cpu_fan),
            widgets::GaugeKind::Neutra,
        ),
        (
            "Ventoinha da GPU",
            "0",
            "8.500",
            gauge_fan(gpu_fan),
            widgets::GaugeKind::Neutra,
        ),
    ];
    // Em retrato a grade é 2x2: temperaturas na linha de cima,
    // ventoinhas embaixo — a mesma ordem do plano.
    for (cell, (title, min, max, value, kind)) in p.gauges.iter().zip(ordem) {
        widgets::gauge(ui, at(*cell), title, min, max, value, kind);
    }
}

/// Altura uniforme dos cinco cartões de preset: a maior necessidade,
/// com a descrição quebrada dentro da largura medida.
fn presets_height(ui: &Ui, w: f32) -> f32 {
    let cell_w = (w - layout::GAP * 4.0) / 5.0;
    let inner_w = cell_w - 28.0;
    let name_font = theme::bold(15.0);
    let desc_font = theme::font(13.0);
    let p = ui.painter();
    PRESETS
        .iter()
        .map(|(name, desc)| {
            let nh = p
                .layout_no_wrap((*name).into(), name_font.clone(), theme::ROTULO)
                .size()
                .y;
            let dh = p
                .layout((*desc).into(), desc_font.clone(), theme::ROTULO, inner_w)
                .size()
                .y;
            12.0 + nh + 4.0 + dh + 10.0
        })
        .fold(0.0, f32::max)
        .max(layout::PRESETS_MIN)
}

fn presets(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx, p: &Plan, at: impl Fn(Cell) -> Rect) {
    // Clicáveis na M3: o cartão só ganha borda de ativo quando o
    // Status do serviço confirma o preset; antes disso fica pendente.
    let up = st.service_up(Instant::now());
    let pui = ui.painter();
    let name_font = theme::bold(15.0);
    let desc_font = theme::font(13.0);
    for (cell, (name, desc)) in p.presets.iter().zip(PRESETS.iter()) {
        let r = at(*cell);
        let ativo = st
            .status
            .as_ref()
            .is_some_and(|s| s.preset.eq_ignore_ascii_case(name));
        let pendente = st
            .pending
            .as_deref()
            .is_some_and(|x| x.eq_ignore_ascii_case(name));
        let resp = ui.interact(
            r,
            ui.scope_id().with("ov-preset").with(*name),
            if up { Sense::click() } else { Sense::hover() },
        );
        let (bg, borda) = if ativo {
            (theme::SELECIONADO, theme::DESTAQUE)
        } else if pendente {
            (theme::CARD2, theme::AVISO)
        } else if resp.hovered() && up {
            (theme::CARD2, theme::BORDA)
        } else {
            (theme::CARD, theme::BORDA)
        };
        pui.rect(
            r.shrink(1.0),
            12.0,
            bg,
            Stroke::new(1.0, borda),
            StrokeKind::Outside,
        );
        let inner = r.shrink2(vec2(14.0, 0.0));
        let nome_cor = if ativo { theme::TEXTO } else { theme::ROTULO };
        let name_h = pui
            .layout_no_wrap((*name).into(), name_font.clone(), nome_cor)
            .size()
            .y;
        pui.text(
            pos2(inner.left(), inner.top() + 12.0),
            Align2::LEFT_TOP,
            name,
            name_font.clone(),
            nome_cor,
        );
        // Descrição quebrada dentro da largura — nunca cortada.
        let gal = pui.layout(
            if pendente {
                "Aplicando…".into()
            } else {
                (*desc).into()
            },
            desc_font.clone(),
            theme::ROTULO.linear_multiply(0.75),
            inner.width(),
        );
        pui.galley(
            pos2(inner.left(), inner.top() + 12.0 + name_h + 4.0),
            gal,
            theme::ROTULO.linear_multiply(0.75),
        );
        if resp.clicked() && up {
            // Id do preset = nome de fábrica em minúsculas sem acento.
            let id = match *name {
                "Automático" => "automatico",
                "Silencioso" => "silencioso",
                "Equilibrado" => "equilibrado",
                "Jogo" => "jogo",
                "Máximo" => "maximo",
                outro => outro,
            };
            st.pending = Some((*name).into());
            st.refused = None;
            let _ = cmd.send(BusCmd::SetPreset(id.into()));
        }
    }
}

fn bars(ui: &mut Ui, st: &UiState, p: &Plan, at: impl Fn(Cell) -> Rect) {
    // Cartão único das seis barras, como no protótipo.
    card(ui, at(p.bars_card));

    let gpu_awake = st.local.nvidia.state == GpuState::Awake;
    let ram_note = st
        .local
        .ram_total_bytes
        .map(|t| format!("de {}", fmt::gb(t)));
    let (vram_val, vram_note, vram_frac) = if gpu_awake {
        (
            st.local
                .nvidia
                .vram_used_bytes
                .map(fmt::gb)
                .unwrap_or_else(invalid),
            st.local
                .nvidia
                .vram_total_bytes
                .map(|t| format!("de {}", fmt::gb(t))),
            frac_of(
                st.local.nvidia.vram_used_bytes,
                st.local.nvidia.vram_total_bytes,
            ),
        )
    } else {
        (gpu_state_text(st), None, None)
    };
    let disk_note = st
        .local
        .disk_total_bytes
        .map(|t| format!("de {}", fmt::gb_disco(t)));
    let battery_val = st
        .local
        .battery
        .capacity_pct
        .map(|v| format!("{v}%"))
        .unwrap_or_else(invalid);
    let bnote = battery_note(st);

    type Bar = (
        &'static str,
        String,
        Option<f32>,
        Option<String>,
        Option<Color32>,
    );
    let dados: [Bar; 6] = [
        (
            "Uso da CPU",
            pct_text(st.local.cpu_usage_pct),
            st.local.cpu_usage_pct.map(|v| v / 100.0),
            cpu_temp_note(st),
            None,
        ),
        (
            "Uso da GPU",
            gpu_use_text(st),
            gpu_use_frac(st),
            gpu_temp_note(st),
            None,
        ),
        (
            "Memória RAM",
            st.local.ram_used_bytes.map(fmt::gb).unwrap_or_else(invalid),
            frac_of(st.local.ram_used_bytes, st.local.ram_total_bytes),
            ram_note.clone(),
            None,
        ),
        (
            "Memória de vídeo",
            vram_val,
            vram_frac,
            vram_note.clone(),
            None,
        ),
        (
            "Disco do sistema",
            st.local
                .disk_used_bytes
                .map(fmt::gb_disco)
                .unwrap_or_else(invalid),
            frac_of(st.local.disk_used_bytes, st.local.disk_total_bytes),
            disk_note.clone(),
            None,
        ),
        (
            "Bateria",
            battery_val,
            st.local.battery.capacity_pct.map(|v| v as f32 / 100.0),
            Some(bnote.clone()),
            Some(theme::OK),
        ),
    ];
    for (cell, (label, value, frac, note, color)) in p.bars.iter().zip(dados.iter()) {
        widgets::bar(ui, at(*cell), label, value, *frac, note.as_deref(), *color);
    }
}

fn bottom(ui: &mut Ui, st: &UiState, p: &Plan, at: impl Fn(Cell) -> Rect) {
    notebook_card(ui, at(p.notebook), st);
    let hr = at(p.history);
    card(ui, hr);
    widgets::history_chart(ui, hr.shrink(layout::PAD), &st.history);
}

fn card(ui: &Ui, r: Rect) {
    ui.painter().rect(
        r,
        12.0,
        theme::CARD,
        Stroke::new(1.0, theme::BORDA),
        StrokeKind::Outside,
    );
}

fn cpu_temp_note(st: &UiState) -> Option<String> {
    if !st.service_up(Instant::now()) {
        return Some("Indisponível".into());
    }
    st.tele
        .as_ref()
        .and_then(|t| (t.valid_mask & VALID_CPU_TEMP != 0).then_some(fmt::temp(t.cpu_temp_mc)))
}

fn gpu_temp_note(st: &UiState) -> Option<String> {
    if st.local.nvidia.state == GpuState::Sleeping {
        return Some("em repouso".into());
    }
    if !st.service_up(Instant::now()) {
        return Some("Indisponível".into());
    }
    st.tele
        .as_ref()
        .and_then(|t| (t.valid_mask & VALID_GPU_TEMP != 0).then_some(fmt::temp(t.gpu_temp_mc)))
}

fn invalid() -> String {
    "Indisponível".to_string()
}

fn pct_text(v: Option<f32>) -> String {
    v.map(|v| format!("{:.0}%", v.round()))
        .unwrap_or_else(invalid)
}

fn gauge_temp(temp_mc: Option<i64>) -> GaugeValue {
    match temp_mc {
        Some(t) => GaugeValue::Filled {
            frac: (t as f32 / 1000.0 - TEMP_MIN) / (TEMP_MAX - TEMP_MIN),
            text: ((t as f32 / 1000.0).round() as i64).to_string(),
            unit: "°C",
        },
        None => GaugeValue::Text("Indisponível"),
    }
}

fn gauge_temp_gpu(temp_mc: Option<i64>, st: &UiState) -> GaugeValue {
    if st.local.nvidia.state == GpuState::Sleeping {
        return GaugeValue::Text("Em repouso");
    }
    gauge_temp(temp_mc)
}

fn gauge_fan(rpm: Option<i64>) -> GaugeValue {
    match rpm {
        Some(r) => GaugeValue::Filled {
            frac: r as f32 / FAN_MAX,
            text: fmt::thousands(r),
            unit: "RPM",
        },
        None => GaugeValue::Text("Indisponível"),
    }
}

fn gpu_state_text(st: &UiState) -> String {
    match st.local.nvidia.state {
        GpuState::Sleeping => "Em repouso".to_string(),
        _ => invalid(),
    }
}

fn gpu_use_text(st: &UiState) -> String {
    match st.local.nvidia.state {
        GpuState::Awake => pct_text(st.local.nvidia.usage_pct),
        _ => gpu_state_text(st),
    }
}

fn gpu_use_frac(st: &UiState) -> Option<f32> {
    (st.local.nvidia.state == GpuState::Awake)
        .then_some(st.local.nvidia.usage_pct)
        .flatten()
        .map(|v| v / 100.0)
}

fn frac_of(used: Option<u64>, total: Option<u64>) -> Option<f32> {
    match (used, total) {
        (Some(u), Some(t)) if t > 0 => Some(u as f32 / t as f32),
        _ => None,
    }
}

/// O limite de 80% vem do `GetDevices` do serviço — a janela não lê
/// `$NS` (item 11, armadilha 10: cada leitura é linha no kernel).
fn battery_note(st: &UiState) -> String {
    match st.devices.as_ref().map(|d| &d.battery_limit) {
        Some(l) if l.known && l.value == 1 && st.local.battery.parada_no_limite() => {
            "no limite".to_string()
        }
        _ => st.local.battery.situacao().to_string(),
    }
}

fn notebook_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    card(ui, cell);
    let inner = cell.shrink(layout::PAD);
    let p = ui.painter_at(cell);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Este notebook",
        theme::bold(16.0),
        theme::TEXTO,
    );

    let gpu_name = st
        .local
        .nvidia
        .name
        .as_deref()
        .map(|n| crate::gpu::short_name(n).to_string())
        .unwrap_or_else(|| "Indisponível".into());
    let driver = st
        .local
        .nvidia
        .driver
        .clone()
        .unwrap_or_else(|| "Indisponível".into());
    let servico = if st.service_up(Instant::now()) {
        st.status
            .as_ref()
            .map(|s| format!("Ativo {}", s.app_version))
            .unwrap_or_else(|| "Ativo".into())
    } else if st.health_present() {
        "Sem resposta".to_string()
    } else {
        "Parado".to_string()
    };
    let limite = match st.devices.as_ref().map(|d| &d.battery_limit) {
        Some(l) if l.known && l.value == 1 => "80%".to_string(),
        Some(l) if l.known => "Desligado".to_string(),
        _ => "Indisponível".to_string(),
    };
    let linhas: [(String, String); 6] = [
        (
            "Modelo".into(),
            st.local
                .product_name
                .clone()
                .unwrap_or_else(|| "Indisponível".into()),
        ),
        (
            "Processador".into(),
            st.local
                .cpu_name
                .clone()
                .unwrap_or_else(|| "Indisponível".into()),
        ),
        ("Placa de vídeo".into(), gpu_name),
        ("Driver NVIDIA".into(), driver),
        ("Limite da bateria".into(), limite),
        ("Serviço".into(), servico),
    ];

    // As linhas dividem o resto do cartão por igual.
    let title_h = 20.0;
    let row_h = (inner.height() - title_h - 10.0) / linhas.len() as f32;
    for (i, (label, value)) in linhas.iter().enumerate() {
        let y = inner.top() + title_h + 10.0 + i as f32 * row_h + (row_h - 19.0) / 2.0;
        let resp = ui.interact(
            Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), row_h.min(24.0))),
            ui.scope_id().with("nb").with(label.as_str()),
            Sense::hover(),
        );
        // Rótulo à esquerda, valor à direita, fonte normal da interface.
        let vfont = theme::font(14.0);
        let (vgal, vcut) =
            widgets::ellipsize(&p, value, &vfont, theme::TEXTO, inner.width() * 0.62);
        let vw = vgal.size().x;
        p.galley(pos2(inner.right() - vw, y), vgal, theme::TEXTO);
        if vcut {
            resp.clone().on_hover_text(value);
        }
        let lfont = theme::font(15.0);
        let (lgal, lcut) =
            widgets::ellipsize(&p, label, &lfont, theme::ROTULO, inner.width() - vw - 16.0);
        p.galley(pos2(inner.left(), y), lgal, theme::ROTULO);
        if lcut {
            resp.clone().on_hover_text(label);
        }
    }
}
