//! Memória e disco: RAM em uso (gauge + campos), partições,
//! leitura/gravação, histórico com abas e maiores consumidores.
//! Tudo leitura local — temperatura do NVMe e a lista de programas
//! só são lidas nesta tela, a cada 5 s.

use egui::{Align2, Rect, Sense, Ui, pos2, vec2};

use crate::bus::CmdTx;
use crate::fmt;
use crate::layout;
use crate::state::{DiskSpace, UiState};
use crate::theme;
use crate::widgets::{self, ChartSeries, GaugeValue, TableRow};

const ROW_H: f32 = 26.0;
/// Linhas reservadas para a lista de programas (`local.rs` lê 8).
const TOP_ROWS: usize = 8;
const TABS: [&str; 2] = ["RAM", "Disco"];

/// Fim da escala da aba Disco, em MB/s: o primeiro valor redondo que
/// cobre o maior ponto visível (mínimo de 10 MB/s, do DESIGN). Assim
/// os rótulos do meio também saem redondos.
fn escala_mb(maior_bps: f32) -> i64 {
    let mb = maior_bps / 1_000_000.0;
    let mut base = 10_i64;
    loop {
        for m in [1, 2, 4, 8] {
            if (base * m) as f32 >= mb {
                return base * m;
            }
        }
        base *= 10;
    }
}

pub fn draw(ui: &mut Ui, st: &mut UiState, _cmd: &CmdTx) {
    let w = ui.available_width();
    let left_w = ((w - layout::GAP) * 0.27).clamp(250.0, 380.0);
    let right_w = w - left_w - layout::GAP;

    let s = layout::gauge_scale(left_w - 2.0 * layout::PAD);
    let gauge_h = 24.0 + layout::gauge_height(s);
    let left_h = layout::PAD + gauge_h + 6.0 + 4.0 * ROW_H + layout::PAD;

    let n_disks = st.local.disks.len().max(1);
    // Discos: título + por disco (linha rótulo+valor, barra, nota) +
    // leitura/gravação.
    let disks_h = layout::PAD + 26.0 + n_disks as f32 * 66.0 + 8.0 + 42.0 + layout::PAD;
    // Histórico logo abaixo dos discos: os dois juntos têm a altura da
    // coluna da RAM, sem sobrar cartão vazio.
    let hist_h = (left_h - disks_h - layout::GAP).max(230.0);
    let top_h = disks_h + layout::GAP + hist_h;
    let progs_h = layout::PAD + 26.0 + widgets::table_height(TOP_ROWS) + layout::PAD;
    let total_h = top_h + layout::GAP + progs_h + 8.0;

    let (rect, _) = ui.allocate_exact_size(
        vec2(w, total_h.max(ui.clip_rect().height())),
        Sense::hover(),
    );

    // Coluna esquerda: gauge de RAM + campos.
    let left = Rect::from_min_size(rect.min, vec2(left_w, top_h));
    widgets::card(&ui.painter_at(left), left);
    let inner = left.shrink2(vec2(layout::PAD, 0.0));
    widgets::gauge(
        ui,
        Rect::from_min_size(
            inner.min + vec2(0.0, layout::PAD),
            vec2(inner.width(), gauge_h),
        ),
        "Memória RAM",
        "0",
        &st.local
            .ram_total_bytes
            .map(|b| ((b as f64 / 1_073_741_824.0).ceil() as i64).to_string())
            .unwrap_or_else(|| "0".into()),
        gauge_ram(st),
        widgets::GaugeKind::Ruim,
    );
    ram_rows(ui, inner, inner.top() + layout::PAD + gauge_h + 6.0, st);

    // Coluna direita: discos + leitura/gravação, e o histórico.
    let rx = rect.left() + left_w + layout::GAP;
    let disks = Rect::from_min_size(pos2(rx, rect.top()), vec2(right_w, disks_h));
    let hist = Rect::from_min_size(
        pos2(rx, rect.top() + disks_h + layout::GAP),
        vec2(right_w, hist_h),
    );
    disks_card(ui, disks, st);

    // Embaixo, na largura toda: os programas.
    let progs = Rect::from_min_size(
        pos2(rect.left(), rect.top() + top_h + layout::GAP),
        vec2(w, progs_h),
    );
    history_card(ui, hist, st);
    programs_card(ui, progs, st);
}

fn gauge_ram(st: &UiState) -> GaugeValue {
    match (st.local.ram_used_bytes, st.local.ram_total_bytes) {
        (Some(u), Some(t)) if t > 0 => GaugeValue::Filled {
            frac: u as f32 / t as f32,
            text: format!("{:.1}", u as f64 / 1_073_741_824.0).replace('.', ","),
            unit: "GB",
        },
        _ => GaugeValue::Text("Indisponível"),
    }
}

fn ram_rows(ui: &mut Ui, inner: Rect, top: f32, st: &UiState) {
    let l = &st.local;
    let ind = || "Indisponível".to_string();
    let swap = match (l.swap_used_bytes, l.swap_total_bytes) {
        (_, Some(0)) => "Não há".into(),
        (Some(u), Some(t)) => format!("{} de {}", fmt::gb(u), fmt::gb(t)),
        _ => ind(),
    };
    let rows: Vec<(String, String)> = vec![
        (
            "Em uso".into(),
            l.ram_used_bytes.map(fmt::gb).unwrap_or_else(ind),
        ),
        (
            "Disponível".into(),
            l.ram_available_bytes.map(fmt::gb).unwrap_or_else(ind),
        ),
        (
            "Cache".into(),
            l.ram_cache_bytes.map(fmt::gb).unwrap_or_else(ind),
        ),
        ("Swap".into(), swap),
    ];
    let p = ui.painter_at(inner);
    for (i, (label, value)) in rows.iter().enumerate() {
        let y = top + i as f32 * ROW_H + (ROW_H - 19.0) / 2.0;
        let resp = ui.interact(
            Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), ROW_H)),
            ui.scope_id().with("mem-info").with(label.as_str()),
            Sense::hover(),
        );
        let vfont = theme::font(14.0);
        let (vgal, vcut) = widgets::ellipsize(&p, value, &vfont, theme::TEXTO, inner.width() * 0.6);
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

/// Cartão "Discos": uma seção por partição + leitura/gravação.
fn disks_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);
    let p = ui.painter_at(inner);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Discos",
        theme::bold(15.0),
        theme::TEXTO,
    );

    let mut y = inner.top() + 26.0;
    if st.local.disks.is_empty() {
        p.text(
            pos2(inner.left(), y),
            Align2::LEFT_TOP,
            "Indisponível",
            theme::font(14.0),
            theme::ROTULO,
        );
        y += 30.0;
    }
    for d in &st.local.disks {
        y = disk_row(ui, inner, y, d, st);
        y += 14.0;
    }

    // Leitura e gravação, lado a lado.
    y += 8.0;
    let half = inner.width() / 2.0;
    for (i, (rotulo, bps)) in [
        ("Leitura", st.local.disk_read_bps),
        ("Gravação", st.local.disk_write_bps),
    ]
    .iter()
    .enumerate()
    {
        let x = inner.left() + i as f32 * half;
        p.text(
            pos2(x, y),
            Align2::LEFT_TOP,
            *rotulo,
            theme::font(14.0),
            theme::ROTULO,
        );
        p.text(
            pos2(x, y + 20.0),
            Align2::LEFT_TOP,
            bps.map(fmt::mb_s).unwrap_or_else(|| "Indisponível".into()),
            theme::bold(18.0),
            theme::TEXTO,
        );
    }
}

/// Uma partição: rótulo + "X de Y GB" à direita, barra e a nota
/// "Montado em … · N GB livres" (o Sistema leva a temperatura do NVMe).
fn disk_row(ui: &mut Ui, inner: Rect, y: f32, d: &DiskSpace, st: &UiState) -> f32 {
    let p = ui.painter_at(inner);
    let value = match (d.used_bytes, d.total_bytes) {
        (Some(u), Some(t)) => format!("{} de {}", fmt::gb_disco(u), fmt::gb_disco(t)),
        _ => "Indisponível".into(),
    };
    let frac = match (d.used_bytes, d.total_bytes) {
        (Some(u), Some(t)) if t > 0 => Some(u as f32 / t as f32),
        _ => None,
    };
    let vfont = theme::font(14.0);
    let (vgal, _) = widgets::ellipsize(&p, &value, &vfont, theme::TEXTO, inner.width() * 0.6);
    let vw = vgal.size().x;
    p.galley(pos2(inner.right() - vw, y), vgal, theme::TEXTO);
    p.text(
        pos2(inner.left(), y),
        Align2::LEFT_TOP,
        &d.label,
        theme::bold(14.0),
        theme::TEXTO,
    );

    let track = Rect::from_min_size(pos2(inner.left(), y + 22.0), vec2(inner.width(), 7.0));
    p.rect_filled(track, 3.5, theme::TRILHO);
    if let Some(f) = frac {
        let fill = Rect::from_min_size(track.min, vec2(inner.width() * f.clamp(0.0, 1.0), 7.0));
        p.rect_filled(fill, 3.5, theme::bar_color(f * 100.0));
    }

    // Nota: ponto de montagem + livres; no Sistema, a temperatura do
    // NVMe (só é lida nesta tela).
    let mut nota = d.mount.clone();
    if let Some(f) = d.free_bytes {
        nota += &format!(" · {} livres", fmt::gb_disco(f));
    }
    if d.label == "Sistema" {
        nota += &match st.local.nvme_temp_mc {
            Some(mc) => format!(" · NVMe a {}", fmt::temp(mc)),
            None => String::new(),
        };
    }
    let (ngal, ncut) =
        widgets::ellipsize(&p, &nota, &theme::font(12.0), theme::ROTULO, inner.width());
    p.galley(pos2(inner.left(), y + 36.0), ngal, theme::ROTULO);
    if ncut {
        let r = Rect::from_min_size(pos2(inner.left(), y + 36.0), vec2(inner.width(), 14.0));
        ui.interact(
            r,
            ui.scope_id().with("disk-note").with(&d.label),
            Sense::hover(),
        )
        .on_hover_text(&nota);
    }
    y + 36.0 + 16.0
}

/// Histórico com abas: RAM em uso (azul) ou leitura/gravação do
/// disco (escala se ajusta ao maior valor visível, mínimo 10 MB/s).
fn history_card(ui: &mut Ui, cell: Rect, st: &mut UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);

    let tab_rect = Rect::from_min_size(inner.left_top(), vec2(inner.width(), 34.0));
    if let Some(label) = widgets::segmented(
        ui,
        tab_rect,
        &TABS.map(|t| (t, true)),
        Some(TABS[st.mem_tab.min(TABS.len() - 1)]),
        "",
        false,
    ) {
        st.mem_tab = TABS.iter().position(|t| *t == label).unwrap_or(0);
    }
    let chart = Rect::from_min_max(pos2(inner.left(), inner.top() + 44.0), inner.max);

    if st.mem_tab == 0 {
        let ram_gb = (st.local.ram_total_bytes.unwrap_or(0) as f64 / 1_073_741_824.0).ceil() as f32;
        widgets::series_chart(
            ui,
            chart,
            "",
            &[ChartSeries {
                name: "RAM em uso",
                color: theme::CPU,
                pts: &st.hist_ram_gb,
            }],
            ram_gb.max(1.0),
            &format!("{} GB", ram_gb.max(1.0) as i64),
            1.0,
        );
    } else {
        // A escala se ajusta ao maior valor visível das duas séries.
        let maior = st
            .hist_disk_r
            .iter()
            .chain(st.hist_disk_w.iter())
            .filter_map(|(_, v)| *v)
            .fold(0.0_f32, f32::max);
        let top_mb = escala_mb(maior);
        let escala = top_mb as f32 * 1_000_000.0;
        widgets::series_chart(
            ui,
            chart,
            "",
            &[
                ChartSeries {
                    name: "Leitura",
                    color: theme::CPU,
                    pts: &st.hist_disk_r,
                },
                ChartSeries {
                    name: "Gravação",
                    color: theme::GPU,
                    pts: &st.hist_disk_w,
                },
            ],
            escala,
            &format!("{top_mb} MB/s"),
            1_000_000.0,
        );
    }
}

/// "O que mais consome memória": top programas por RAM.
fn programs_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    widgets::card(&ui.painter_at(cell), cell);
    let inner = cell.shrink(layout::PAD);
    ui.painter_at(inner).text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "O que mais consome memória",
        theme::bold(15.0),
        theme::TEXTO,
    );
    let tbody = Rect::from_min_max(pos2(inner.left(), inner.top() + 26.0), inner.max);
    let rows: Vec<TableRow> = st
        .local
        .programs
        .iter()
        .map(|p| TableRow {
            cells: vec![p.name.clone(), fmt::gb(p.bytes)],
        })
        .collect();
    widgets::table(
        ui,
        tbody,
        &[("Programa", 0.75, false), ("RAM", 0.25, true)],
        &rows,
        "Nenhum programa",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escala_do_disco_e_redonda() {
        assert_eq!(escala_mb(0.0), 10);
        assert_eq!(escala_mb(10_000_000.0), 10);
        assert_eq!(escala_mb(79_200_000.0), 80);
        assert_eq!(escala_mb(81_000_000.0), 100);
        assert_eq!(escala_mb(3_500_000_000.0), 4_000);
    }
}
