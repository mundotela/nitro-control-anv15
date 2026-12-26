//! Componentes desenhados à mão: gauge, barra, gráfico de histórico e
//! os ícones de linha do menu lateral.

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::Arc;

use egui::epaint::{CircleShape, Galley, PathShape};
use egui::{
    Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::layout;
use crate::state::{HistoryPoint, Screen};
use crate::theme;

/// O ângulo do arco e do ponteiro vem de `layout::gauge_angle` —
/// uma função só, a mesma conta do protótipo.
const ARC_SEGMENTS: usize = 72;
/// Sobreposição de 0,5° entre os segmentos: o arco fica contínuo.
const SEG_OVERLAP: f32 = 0.5 * PI / 180.0;

/// Tipo de escala do gauge — as cores são as do protótipo.
#[derive(Clone, Copy)]
pub enum GaugeKind {
    /// Temperatura e uso: verde → amarelo → vermelho.
    Ruim,
    /// Neutra (ventoinhas): azul → lilás.
    Neutra,
}

const VERM: [u8; 3] = [240, 82, 75];
const AMAR: [u8; 3] = [238, 200, 45];
const VERD: [u8; 3] = [79, 206, 93];
const AZUL: [u8; 3] = [70, 104, 220];
const LILAS: [u8; 3] = [158, 172, 255];

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> Color32 {
    let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8;
    Color32::from_rgb(m(0), m(1), m(2))
}

/// corEm do protótipo: interpola dentro da escala da peça.
pub fn cor_em(kind: GaugeKind, t: f32) -> Color32 {
    let s: &[[u8; 3]] = match kind {
        GaugeKind::Ruim => &[VERD, VERD, AMAR, VERM],
        GaugeKind::Neutra => &[AZUL, LILAS],
    };
    let p = t.clamp(0.0, 0.9999) * (s.len() - 1) as f32;
    let i = p.floor() as usize;
    mix(s[i], s[i + 1], p - i as f32)
}

/// Valor exibido por um gauge.
pub enum GaugeValue {
    /// Fração 0..1 do arco + texto pronto ("58" / "2.712") + unidade.
    Filled {
        frac: f32,
        text: String,
        unit: &'static str,
    },
    /// Sensor sem leitura: trilho vazio e a frase.
    Text(&'static str),
}

/// Desenha o gauge como uma peça só: quadro de 200x188 multiplicado por
/// `s`, centrado na célula. Nenhuma posição interna depende da coluna —
/// só da escala. O título fica na linha própria acima do quadro.
#[allow(clippy::too_many_arguments)]
pub fn gauge(
    ui: &mut Ui,
    cell: Rect,
    title: &str,
    min_label: &str,
    max_label: &str,
    value: GaugeValue,
    kind: GaugeKind,
) {
    let p = ui.painter_at(cell);
    let s = layout::gauge_scale(cell.width());
    let g = layout::GaugeGeom::new(s);

    // O conjunto título+gauge fica centrado; entre o título e o anel há
    // uma distância fixa de ~13 px — a sobra de altura fica fora do
    // conjunto, nunca dentro dele.
    let title_font = theme::font(15.0);
    let th = p
        .layout_no_wrap(title.into(), title_font.clone(), theme::ROTULO)
        .size()
        .y;
    let ring_off = (100.0 - 90.0) * s - g.ring_w / 2.0; // topo do anel no quadro
    let gap = layout::TITLE_GAP;
    let group_h = th + gap + 188.0 * s - ring_off;
    let top = cell.top() + (cell.height() - group_h).max(0.0) / 2.0;
    let frame = Rect::from_min_size(
        pos2(cell.center().x - 100.0 * s, top + th + gap - ring_off),
        vec2(200.0 * s, 188.0 * s),
    );
    p.text(
        pos2(cell.center().x, frame.top() + ring_off - gap),
        Align2::CENTER_BOTTOM,
        title,
        title_font,
        theme::ROTULO,
    );

    let at = |x: f32, y: f32| frame.min + vec2(x, y);
    let center = at(g.cx, g.cy);

    let (frac, needle) = match &value {
        GaugeValue::Filled { frac, .. } => (frac.clamp(0.0, 1.0), true),
        GaugeValue::Text(_) => (0.0, false),
    };

    // Trilho de fundo: arco completo de 270° na cor de trilho.
    arc_segment(
        &p,
        center,
        g.arc_r,
        layout::gauge_angle(0.0),
        layout::gauge_angle(1.0),
        g.arc_w,
        theme::TRILHO,
    );

    // Preenchimento em 72 segmentos que se sobrepõem 0,5° — cada um na
    // cor da posição dele na escala; só os antes do valor aparecem.
    for i in 0..ARC_SEGMENTS {
        if i as f32 / ARC_SEGMENTS as f32 >= frac {
            break;
        }
        let a0 = layout::gauge_angle(i as f32 / ARC_SEGMENTS as f32);
        let a1 = (layout::gauge_angle((i + 1) as f32 / ARC_SEGMENTS as f32) + SEG_OVERLAP)
            .min(layout::gauge_angle(1.0));
        arc_segment(
            &p,
            center,
            g.arc_r,
            a0,
            a1,
            g.arc_w,
            cor_em(kind, i as f32 / 72.0),
        );
    }

    // Anel fino externo: 270° completos, cor do valor, 45% de opacidade.
    let ring_color = if needle {
        cor_em(kind, frac)
    } else {
        theme::ROTULO
    }
    .gamma_multiply(0.45);
    arc_segment(
        &p,
        center,
        g.ring_r,
        layout::gauge_angle(0.0),
        layout::gauge_angle(1.0),
        g.ring_w,
        ring_color,
    );

    // Ponteiro: (100,112)→(100,42) girado -135°+270°·t — a ponta longa
    // termina no mesmo ângulo do fim do arco, a cauda do lado oposto.
    if needle {
        let (base, tip) = layout::needle_points(s, frac);
        p.line_segment(
            [at(base.0, base.1), at(tip.0, tip.1)],
            Stroke::new(2.4 * s, Color32::WHITE),
        );
        p.add(CircleShape::filled(
            center,
            g.hub_r,
            Color32::from_rgb(0xc6, 0xcb, 0xe6),
        ));
    }

    // Valor e unidade nas baselines do SVG; fonte normal da interface.
    match &value {
        GaugeValue::Filled { text, unit, .. } => {
            p.text(
                at(100.0 * s, g.value_y),
                Align2::CENTER_BOTTOM,
                text,
                theme::bold(27.0 * s),
                theme::TEXTO,
            );
            p.text(
                at(100.0 * s, g.unit_y),
                Align2::CENTER_BOTTOM,
                unit,
                theme::font(12.0 * s),
                theme::ROTULO,
            );
        }
        GaugeValue::Text(phrase) => {
            p.text(
                at(100.0 * s, g.value_y),
                Align2::CENTER_BOTTOM,
                phrase,
                theme::font(14.0 * s),
                theme::ROTULO,
            );
        }
    }

    // Extremos da escala, centrados em (36,180) e (164,180) do quadro.
    let lim_font = theme::font(10.5 * s);
    p.text(
        at(g.lim_min_x, g.lim_y),
        Align2::CENTER_BOTTOM,
        min_label,
        lim_font.clone(),
        theme::ROTULO,
    );
    p.text(
        at(g.lim_max_x, g.lim_y),
        Align2::CENTER_BOTTOM,
        max_label,
        lim_font,
        theme::ROTULO,
    );
}

fn arc_segment(p: &Painter, c: Pos2, r: f32, a0: f32, a1: f32, width: f32, color: Color32) {
    if a1 <= a0 {
        return;
    }
    let steps = ((a1 - a0).abs() * r / 6.0).ceil().max(2.0) as usize;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / steps as f32;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(PathShape::line(pts, Stroke::new(width, color)));
}

/// Encurta o texto com "…" até caber em `max_w`. Devolve a galley e se
/// ficou cortado — a dica no hover só existe quando há reticências.
pub fn ellipsize(
    p: &Painter,
    text: &str,
    font: &FontId,
    color: Color32,
    max_w: f32,
) -> (Arc<Galley>, bool) {
    let gal = p.layout_no_wrap(text.into(), font.clone(), color);
    if gal.size().x <= max_w {
        return (gal, false);
    }
    let mut n = text.chars().count().saturating_sub(1);
    loop {
        let cand: String = text.chars().take(n).collect::<String>() + "…";
        let g = p.layout_no_wrap(cand, font.clone(), color);
        if g.size().x <= max_w || n == 0 {
            return (g, true);
        }
        n -= 1;
    }
}

/// Uma das seis barras da Visão geral, dentro da célula `cell` (62 px).
pub fn bar(
    ui: &mut Ui,
    cell: Rect,
    label: &str,
    value: &str,
    frac: Option<f32>,
    note: Option<&str>,
    color: Option<Color32>,
) {
    let resp = ui.interact(cell, ui.scope_id().with(label), Sense::hover());
    let p = ui.painter_at(cell);
    let w = cell.width();

    // Linha 1: rótulo à esquerda e nota à direita, as duas medidas.
    let note_gap = if note.is_some() { 8.0 } else { 0.0 };
    let note_font = theme::font(13.0);
    let note_max = w * 0.45;
    if let Some(n) = note {
        let (gal, cut) = ellipsize(&p, n, &note_font, theme::ROTULO, note_max);
        let gw = gal.size().x;
        p.galley(
            pos2(cell.right() - gw, cell.top() + 2.0),
            gal,
            theme::ROTULO,
        );
        if cut {
            resp.clone().on_hover_text(n);
        }
    }
    let note_w = note
        .map(|n| {
            ellipsize(&p, n, &note_font, theme::ROTULO, note_max)
                .0
                .size()
                .x
        })
        .unwrap_or(0.0);
    let label_font = theme::font(15.0);
    let (gal, cut) = ellipsize(&p, label, &label_font, theme::ROTULO, w - note_w - note_gap);
    p.galley(cell.left_top() + vec2(0.0, 1.0), gal, theme::ROTULO);
    if cut {
        resp.clone().on_hover_text(label);
    }

    // Linha 2: valor na fonte normal da interface.
    let value_font = theme::bold(20.0);
    let value_color = if frac.is_some() {
        theme::TEXTO
    } else {
        theme::ROTULO
    };
    let (gal, cut) = ellipsize(&p, value, &value_font, value_color, w);
    p.galley(cell.left_top() + vec2(0.0, 24.0), gal, value_color);
    if cut {
        resp.clone().on_hover_text(value);
    }

    // Linha 3: trilho e preenchimento.
    let track = Rect::from_min_size(cell.left_top() + vec2(0.0, 52.0), vec2(w, 7.0));
    p.rect_filled(track, 3.5, theme::TRILHO);
    if let Some(f) = frac {
        let fill = Rect::from_min_size(track.min, vec2(w * f.clamp(0.0, 1.0), 7.0));
        p.rect_filled(
            fill,
            3.5,
            color.unwrap_or_else(|| theme::bar_color(f * 100.0)),
        );
    }
}

/// Gráfico do histórico de temperatura, 3 minutos, dentro de `rect`.
/// Série (horário, valor) de um campo do histórico.
fn serie_pts<'a>(
    history: &'a VecDeque<HistoryPoint>,
    f: fn(&HistoryPoint) -> Option<f32>,
) -> impl Iterator<Item = (std::time::Instant, Option<f32>)> + 'a {
    history.iter().map(move |h| (h.at, f(h)))
}

pub fn history_chart(ui: &mut Ui, rect: Rect, history: &VecDeque<HistoryPoint>) {
    let p = ui.painter_at(rect);

    // O eixo da direita reserva a largura medida do maior rótulo —
    // "100 °C" nunca fica cortado.
    let label_font = theme::font(11.0);
    let axis_w = ["100 °C", "80", "60", "40", "20"]
        .iter()
        .map(|s| {
            p.layout_no_wrap((*s).into(), label_font.clone(), theme::ROTULO)
                .size()
                .x
        })
        .fold(0.0, f32::max)
        + 6.0;
    let left_axis = 8.0;
    // ≥12 px entre o título/legenda e a linha de 100 °C.
    let top_pad = 40.0;
    let plot = Rect::from_min_max(
        pos2(rect.left() + left_axis, rect.top() + top_pad),
        pos2(rect.right() - axis_w, rect.bottom() - 20.0),
    );

    p.text(
        pos2(rect.left() + left_axis, rect.top() + 4.0),
        Align2::LEFT_TOP,
        "Temperatura",
        theme::font(15.0),
        theme::ROTULO,
    );

    // Legenda alinhada à direita do gráfico, com larguras medidas.
    let mut lx = plot.right();
    for (name, c) in [("GPU", theme::GPU), ("CPU", theme::CPU)] {
        let nw = p
            .layout_no_wrap(name.into(), theme::font(13.0), theme::TEXTO2)
            .size()
            .x;
        lx -= nw;
        p.text(
            pos2(lx, rect.top() + 12.0),
            Align2::LEFT_CENTER,
            name,
            theme::font(13.0),
            theme::TEXTO2,
        );
        lx -= 20.0;
        p.rect_filled(
            Rect::from_center_size(pos2(lx + 4.0, rect.top() + 12.0), vec2(8.0, 8.0)),
            2.0,
            c,
        );
        lx -= 24.0;
    }

    let t_min = 20.0_f32;
    let t_max = 100.0_f32;
    let y = |t: f32| plot.bottom() - (t - t_min) / (t_max - t_min) * plot.height();

    // Grade tracejada e rótulos inteiros à direita.
    for t in [20, 40, 60, 80, 100] {
        dashed_hline(&p, plot.left(), plot.right(), y(t as f32));
        let label = if t == 100 {
            "100 °C".to_string()
        } else {
            t.to_string()
        };
        p.text(
            pos2(plot.right() + 6.0, y(t as f32)),
            Align2::LEFT_CENTER,
            label,
            label_font.clone(),
            theme::ROTULO,
        );
    }

    // Eixo x = horário real da leitura, "agora" na borda direita: um
    // serviço parado avança o tempo e deixa um vazio, e os primeiros
    // segundos depois de abrir não esticam pela largura toda.
    let now = std::time::Instant::now();
    let span = crate::state::HISTORY_SPAN.as_secs_f32();
    let x = |at: std::time::Instant| {
        let age = now.saturating_duration_since(at).as_secs_f32();
        plot.right() - age / span * plot.width()
    };
    // Lacuna maior que ~3 s também não liga (cobre perdas sem `None`).
    let gap = std::time::Duration::from_secs(3);
    for (pts, color) in [
        (serie_pts(history, |h| h.cpu_c), theme::CPU),
        (serie_pts(history, |h| h.gpu_c), theme::GPU),
    ] {
        for run in crate::state::history_runs(pts, gap) {
            let line: Vec<Pos2> = run.iter().map(|(at, t)| pos2(x(*at), y(*t))).collect();
            p.add(PathShape::line(line, Stroke::new(2.0, color)));
        }
    }

    p.text(
        pos2(plot.left(), rect.bottom() - 16.0),
        Align2::LEFT_TOP,
        "há 3 min",
        theme::font(12.0),
        theme::ROTULO,
    );
    p.text(
        pos2(plot.right(), rect.bottom() - 16.0),
        Align2::RIGHT_TOP,
        "agora",
        theme::font(12.0),
        theme::ROTULO,
    );
}

/// Uma série do gráfico genérico de histórico (3 min, por horário).
pub struct ChartSeries<'a> {
    pub name: &'a str,
    pub color: Color32,
    pub pts: &'a VecDeque<(std::time::Instant, Option<f32>)>,
}

/// Versão genérica de `history_chart`: título, legenda medida à
/// direita a partir das séries, grade tracejada com 5 rótulos —
/// `top_label` leva a unidade ("100 %", "16 GB", "95 W") e
/// `tick_div` converte os rótulos intermediários para a mesma
/// unidade (ex.: bytes → MB/s com 1e6). Escala 0..=`y_max`;
/// lacunas viram vazio, como na Visão geral.
pub fn series_chart(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    series: &[ChartSeries],
    y_max: f32,
    top_label: &str,
    tick_div: f32,
) {
    let p = ui.painter_at(rect);
    let label_font = theme::font(11.0);

    // O eixo da direita reserva a largura medida do maior rótulo.
    let axis_w = [top_label, "25", "50", "75"]
        .iter()
        .map(|s| {
            p.layout_no_wrap((*s).into(), label_font.clone(), theme::ROTULO)
                .size()
                .x
        })
        .fold(0.0, f32::max)
        + 6.0;
    let left_axis = 8.0;
    let top_pad = 40.0;
    let plot = Rect::from_min_max(
        pos2(rect.left() + left_axis, rect.top() + top_pad),
        pos2(rect.right() - axis_w, rect.bottom() - 20.0),
    );

    p.text(
        pos2(rect.left() + left_axis, rect.top() + 4.0),
        Align2::LEFT_TOP,
        title,
        theme::font(15.0),
        theme::ROTULO,
    );

    // Legenda alinhada à direita do gráfico, larguras medidas.
    let mut lx = plot.right();
    for s in series.iter().rev() {
        let nw = p
            .layout_no_wrap(s.name.into(), theme::font(13.0), theme::TEXTO2)
            .size()
            .x;
        lx -= nw;
        p.text(
            pos2(lx, rect.top() + 12.0),
            Align2::LEFT_CENTER,
            s.name,
            theme::font(13.0),
            theme::TEXTO2,
        );
        lx -= 20.0;
        p.rect_filled(
            Rect::from_center_size(pos2(lx + 4.0, rect.top() + 12.0), vec2(8.0, 8.0)),
            2.0,
            s.color,
        );
        lx -= 24.0;
    }

    let ymax = y_max.max(f32::EPSILON);
    let y = |v: f32| plot.bottom() - (v / ymax).clamp(0.0, 1.0) * plot.height();

    // Grade tracejada e rótulos: 0, 25%, 50%, 75% e o topo com unidade.
    for i in 0..=4 {
        let v = ymax * i as f32 / 4.0;
        let vd = v / tick_div;
        dashed_hline(&p, plot.left(), plot.right(), y(v));
        let label = if i == 4 {
            top_label.to_string()
        } else if vd.fract() == 0.0 {
            format!("{}", vd as i64)
        } else {
            format!("{vd:.1}").replace('.', ",")
        };
        p.text(
            pos2(plot.right() + 6.0, y(v)),
            Align2::LEFT_CENTER,
            label,
            label_font.clone(),
            theme::ROTULO,
        );
    }

    // Eixo x = horário real, "agora" à direita — serviço parado ou
    // NVML fechada avança o tempo e deixa um vazio.
    let now = std::time::Instant::now();
    let span = crate::state::HISTORY_SPAN.as_secs_f32();
    let x = |at: std::time::Instant| {
        let age = now.saturating_duration_since(at).as_secs_f32();
        plot.right() - age / span * plot.width()
    };
    let gap = std::time::Duration::from_secs(3);
    for s in series {
        let pts = s.pts.iter().map(|(at, v)| (*at, *v));
        for run in crate::state::history_runs(pts, gap) {
            let line: Vec<Pos2> = run.iter().map(|(at, v)| pos2(x(*at), y(*v))).collect();
            p.add(PathShape::line(line, Stroke::new(2.0, s.color)));
        }
    }

    p.text(
        pos2(plot.left(), rect.bottom() - 16.0),
        Align2::LEFT_TOP,
        "há 3 min",
        theme::font(12.0),
        theme::ROTULO,
    );
    p.text(
        pos2(plot.right(), rect.bottom() - 16.0),
        Align2::RIGHT_TOP,
        "agora",
        theme::font(12.0),
        theme::ROTULO,
    );
}

/// Uma linha de tabela já formatada (o nome elipsado é só a primeira
/// coluna — a dica no hover mostra o inteiro).
pub struct TableRow {
    pub cells: Vec<String>,
}

/// Tabela simples: cabeçalho em rótulo, uma linha por item, primeira
/// coluna elipsada com dica. `cols` = (título, fração, à direita).
/// `empty` é a frase quando não há linhas (ex.: "Nenhum processo").
pub fn table(ui: &mut Ui, rect: Rect, cols: &[(&str, f32, bool)], rows: &[TableRow], empty: &str) {
    let p = ui.painter_at(rect);
    let head_font = theme::font(13.0);
    let cell_font = theme::font(14.0);
    let row_h = 28.0;

    let col_x = |i: usize| rect.left() + cols[..i].iter().map(|c| c.1 * rect.width()).sum::<f32>();
    let col_w = |i: usize| rect.width() * cols[i].1;

    for (i, (title, _, right)) in cols.iter().enumerate() {
        let cx = col_x(i) + if i == 0 { 0.0 } else { 8.0 };
        let w = col_w(i) - 8.0;
        let (gal, _) = ellipsize(&p, title, &head_font, theme::ROTULO, w);
        let gx = if *right {
            col_x(i) + col_w(i) - gal.size().x
        } else {
            cx
        };
        p.galley(pos2(gx, rect.top() + 4.0), gal, theme::ROTULO);
    }
    dashed_hline(&p, rect.left(), rect.right(), rect.top() + row_h);

    if rows.is_empty() {
        p.text(
            pos2(rect.left(), rect.top() + row_h + 14.0),
            Align2::LEFT_TOP,
            empty,
            cell_font,
            theme::ROTULO,
        );
        return;
    }

    for (r, row) in rows.iter().enumerate() {
        let y = rect.top() + row_h + 4.0 + r as f32 * (row_h - 4.0);
        if y + 22.0 > rect.bottom() {
            break;
        }
        for (i, cell) in row.cells.iter().enumerate().take(cols.len()) {
            let cx = col_x(i) + if i == 0 { 0.0 } else { 8.0 };
            let w = col_w(i) - 8.0;
            let resp = ui.interact(
                Rect::from_min_size(pos2(col_x(i), y), vec2(col_w(i), 20.0)),
                ui.scope_id().with("tbl").with(r).with(i),
                Sense::hover(),
            );
            let color = if i == 0 { theme::TEXTO } else { theme::TEXTO2 };
            let (gal, cut) = ellipsize(&p, cell, &cell_font, color, w);
            let gx = if cols[i].2 {
                col_x(i) + col_w(i) - gal.size().x
            } else {
                cx
            };
            p.galley(pos2(gx, y), gal, color);
            if cut {
                resp.on_hover_text(cell);
            }
        }
        if r + 1 < rows.len() {
            let ly = y + 22.0;
            p.line_segment(
                [pos2(rect.left(), ly), pos2(rect.right(), ly)],
                Stroke::new(1.0, theme::BORDA.linear_multiply(0.5)),
            );
        }
    }
}

/// Altura que a tabela ocupa com `n` linhas (cabeçalho incluso).
pub fn table_height(n: usize) -> f32 {
    if n == 0 {
        // Cabeçalho + a frase de vazio.
        28.0 + 30.0
    } else {
        28.0 + 4.0 + n as f32 * 24.0
    }
}

fn dashed_hline(p: &Painter, x0: f32, x1: f32, y: f32) {
    let mut x = x0;
    while x < x1 {
        let e = (x + 6.0).min(x1);
        p.line_segment([pos2(x, y), pos2(e, y)], Stroke::new(1.0, theme::BORDA));
        x += 12.0;
    }
}

/// Cartão padrão das telas: preenchimento do tema, borda fina, 12 px.
pub fn card(p: &Painter, r: Rect) {
    p.rect(
        r,
        12.0,
        theme::CARD,
        Stroke::new(1.0, theme::BORDA),
        StrokeKind::Outside,
    );
}

/// Linha de ajuste dentro de um cartão (protótipo): título e descrição
/// à esquerda, controle à direita dentro do `Rect` recebido.
/// Devolve o rect da direita já posicionado (altura da linha).
pub fn setting_row(ui: &mut Ui, rect: Rect, title: &str, desc: &str, control_w: f32) -> Rect {
    let p = ui.painter_at(rect);
    let ctrl = Rect::from_min_size(
        pos2(rect.right() - control_w, rect.top()),
        vec2(control_w, rect.height()),
    );
    // Título e descrição quebram na largura livre e ficam centrados
    // como bloco — sem cortar nem invadir o controle da direita.
    let text_w = (ctrl.left() - 16.0 - rect.left()).max(40.0);
    let g_title = p.layout(title.into(), theme::font(15.0), theme::TEXTO, text_w);
    let g_desc = p.layout(desc.into(), theme::font(13.0), theme::ROTULO, text_w);
    let h_title = g_title.size().y;
    let mut y = rect.center().y - (h_title + 4.0 + g_desc.size().y) / 2.0;
    p.galley(pos2(rect.left(), y), g_title, theme::TEXTO);
    y += h_title + 4.0;
    p.galley(pos2(rect.left(), y), g_desc, theme::ROTULO);
    ctrl
}

/// Interruptor liga-desliga do protótipo (pílula 44x24 com a bolinha).
/// `on: None` = valor desconhecido — contorno vazio com um traço no
/// meio, para não parecer desligado; o clique
/// continua valendo, porque escolher um valor é possível (DESIGN).
/// Devolve `true` no clique.
pub fn toggle(ui: &mut Ui, rect: Rect, on: Option<bool>, enabled: bool, salt: &str) -> bool {
    let resp = ui.interact(
        rect,
        ui.scope_id().with("tgl").with(salt),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(rect);
    if on.is_none() {
        p.rect_stroke(
            rect.shrink(1.0),
            rect.height() / 2.0,
            Stroke::new(1.5, theme::ROTULO),
            StrokeKind::Inside,
        );
        p.line_segment(
            [
                rect.center() - vec2(6.0, 0.0),
                rect.center() + vec2(6.0, 0.0),
            ],
            Stroke::new(2.0, theme::ROTULO),
        );
        return resp.clicked();
    }
    let ligado = on.unwrap_or(false);
    let mut bg = if ligado {
        theme::DESTAQUE
    } else {
        theme::TRILHO
    };
    if !enabled {
        bg = bg.linear_multiply(0.4);
    }
    p.rect_filled(rect, rect.height() / 2.0, bg);
    let r = rect.height() / 2.0 - 3.0;
    let cx = if ligado {
        rect.right() - rect.height() / 2.0
    } else {
        rect.left() + rect.height() / 2.0
    };
    p.circle_filled(
        pos2(cx, rect.center().y),
        r,
        if enabled { theme::TEXTO } else { theme::ROTULO },
    );
    resp.clicked()
}

/// Linha segmentada de opções ("Não | 10% | 20% | 30%", perfis).
/// `opts`: (rótulo, habilitada); `disabled_hint` é a dica no hover de
/// opção apagada. `a_direita` encosta na borda direita (linhas de
/// ajuste); senão começa na esquerda. Devolve o rótulo clicado.
pub fn segmented(
    ui: &mut Ui,
    rect: Rect,
    opts: &[(&str, bool)],
    selected: Option<&str>,
    disabled_hint: &str,
    a_direita: bool,
) -> Option<String> {
    let p = ui.painter_at(rect);
    let font = theme::font(14.0);
    let gap = 8.0;
    let ws: Vec<f32> = opts
        .iter()
        .map(|(l, _)| {
            p.layout_no_wrap((*l).into(), font.clone(), theme::TEXTO)
                .size()
                .x
                + 24.0
        })
        .collect();
    let total = ws.iter().sum::<f32>() + gap * (opts.len().saturating_sub(1)) as f32;
    let mut x = if a_direita {
        (rect.right() - total).max(rect.left())
    } else {
        rect.left()
    };
    let mut clicked = None;
    for ((label, enabled), w) in opts.iter().zip(ws) {
        let r = Rect::from_min_size(pos2(x, rect.center().y - 15.0), vec2(w, 30.0));
        let resp = ui.interact(
            r,
            ui.scope_id().with("seg").with(*label),
            if *enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let sel = selected == Some(*label);
        let (bg, borda, fg) = if sel {
            (theme::SELECIONADO, theme::DESTAQUE, theme::TEXTO)
        } else if !*enabled {
            (
                theme::CARD,
                theme::BORDA,
                theme::ROTULO.linear_multiply(0.5),
            )
        } else if resp.hovered() {
            (theme::CARD2, theme::BORDA, theme::TEXTO)
        } else {
            (theme::CARD2, theme::BORDA, theme::TEXTO2)
        };
        p.rect(r, 8.0, bg, Stroke::new(1.0, borda), StrokeKind::Outside);
        p.text(r.center(), Align2::CENTER_CENTER, *label, font.clone(), fg);
        if !*enabled && !disabled_hint.is_empty() {
            resp.clone().on_hover_text(disabled_hint);
        }
        if resp.clicked() {
            clicked = Some((*label).to_string());
        }
        x += w + gap;
    }
    clicked
}

/// Botão de ação das telas ("Calibrar", "Parar", "Cancelar").
pub fn button(ui: &mut Ui, rect: Rect, label: &str, enabled: bool) -> bool {
    let resp = ui.interact(
        rect,
        ui.scope_id().with("btn").with(label),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter_at(rect);
    let (bg, fg) = if !enabled {
        (theme::CARD, theme::ROTULO.linear_multiply(0.5))
    } else {
        (theme::CARD2, theme::TEXTO)
    };
    p.rect(
        rect,
        8.0,
        bg,
        Stroke::new(1.0, theme::BORDA),
        StrokeKind::Outside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font(14.0),
        fg,
    );
    resp.clicked()
}

/// Ícone de linha do menu, desenhado com formas simples.
pub fn icon(p: &Painter, screen: Screen, rect: Rect, color: Color32) {
    let s = Stroke::new(1.6, color);
    let c = rect.center();
    let r = rect.width() / 2.0;
    match screen {
        Screen::Overview => {
            // Grade 2x2 de quadrados arredondados.
            let q = r * 0.62;
            let gap = r * 0.28;
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let cc = c + vec2(dx * (q + gap) * 0.5, dy * (q + gap) * 0.5);
                p.rect_stroke(
                    Rect::from_center_size(cc, vec2(q, q)),
                    2.0,
                    s,
                    StrokeKind::Outside,
                );
            }
        }
        Screen::Fans => {
            // Hélice: círculo central + 3 pás.
            p.add(CircleShape::stroke(c, r * 0.22, s));
            for k in 0..3 {
                let a = k as f32 * 2.0 * PI / 3.0 - PI / 2.0;
                let p1 = c + vec2(a.cos(), a.sin()) * r * 0.22;
                let p2 = c + vec2(a.cos(), a.sin()) * r;
                p.line_segment([p1, p2], s);
                p.add(CircleShape::stroke(
                    c + vec2(a.cos(), a.sin()) * r * 0.62,
                    r * 0.3,
                    s,
                ));
            }
        }
        Screen::Cpu => {
            // Chip: quadrado externo, interno e pinos.
            p.rect_stroke(
                Rect::from_center_size(c, vec2(r * 1.5, r * 1.5)),
                2.0,
                s,
                StrokeKind::Outside,
            );
            p.rect_stroke(
                Rect::from_center_size(c, vec2(r * 0.7, r * 0.7)),
                1.0,
                s,
                StrokeKind::Outside,
            );
            for d in [-0.5, 0.0, 0.5] {
                for (from, to) in [
                    (vec2(d * r * 1.5, -r * 0.85), vec2(d * r * 1.5, -r)),
                    (vec2(d * r * 1.5, r * 0.85), vec2(d * r * 1.5, r)),
                    (vec2(-r * 0.85, d * r * 1.5), vec2(-r, d * r * 1.5)),
                    (vec2(r * 0.85, d * r * 1.5), vec2(r, d * r * 1.5)),
                ] {
                    p.line_segment([c + from, c + to], s);
                }
            }
        }
        Screen::Gpu => {
            // Placa: retângulo com ventoinha.
            let card = Rect::from_center_size(c + vec2(-r * 0.1, 0.0), vec2(r * 1.7, r * 1.1));
            p.rect_stroke(card, 2.0, s, StrokeKind::Outside);
            p.add(CircleShape::stroke(
                card.left_center() + vec2(r * 0.45, 0.0),
                r * 0.28,
                s,
            ));
            p.line_segment(
                [
                    card.right_center() - vec2(r * 0.1, 0.0),
                    card.right_center() + vec2(r * 0.25, 0.0),
                ],
                s,
            );
        }
        Screen::MemDisk => {
            // Pente de memória: retângulo + contatos embaixo.
            let m = Rect::from_center_size(c, vec2(r * 1.6, r * 0.9));
            p.rect_stroke(m, 2.0, s, StrokeKind::Outside);
            for d in [-0.5, -0.17, 0.17, 0.5] {
                p.line_segment(
                    [
                        m.min + vec2(m.width() * (d + 0.5), m.height() * 0.72),
                        m.min + vec2(m.width() * (d + 0.5), m.height()),
                    ],
                    s,
                );
            }
        }
        Screen::Battery => {
            let b = Rect::from_center_size(c + vec2(-r * 0.12, 0.0), vec2(r * 1.5, r * 0.8));
            p.rect_stroke(b, 2.0, s, StrokeKind::Outside);
            p.rect_filled(
                Rect::from_center_size(
                    b.right_center() + vec2(r * 0.12, 0.0),
                    vec2(r * 0.14, r * 0.35),
                ),
                1.5,
                color,
            );
            p.rect_filled(
                Rect::from_min_size(
                    b.min + vec2(2.5, 2.5),
                    vec2(b.width() * 0.55, b.height() - 5.0),
                ),
                1.5,
                color,
            );
        }
        Screen::Keyboard => {
            let k = Rect::from_center_size(c, vec2(r * 1.8, r * 1.1));
            p.rect_stroke(k, 2.0, s, StrokeKind::Outside);
            for row in 0..2 {
                for col in 0..5 {
                    let dot = k.min
                        + vec2(
                            k.width() * (0.16 + col as f32 * 0.17),
                            k.height() * (0.3 + row as f32 * 0.4),
                        );
                    p.add(CircleShape::filled(dot, 1.3, color));
                }
            }
        }
        Screen::System => {
            // Engrenagem: círculo + 6 dentes.
            p.add(CircleShape::stroke(c, r * 0.42, s));
            for k in 0..6 {
                let a = k as f32 * PI / 3.0;
                let p1 = c + vec2(a.cos(), a.sin()) * r * 0.6;
                let p2 = c + vec2(a.cos(), a.sin()) * r;
                p.line_segment([p1, p2], Stroke::new(2.4, color));
            }
        }
    }
}
