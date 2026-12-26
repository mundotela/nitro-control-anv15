//! Ventoinhas: cartões de preset, modo por ventoinha (Automático, Curva
//! ou Fixo), curva editável por arrasto e valor fixo. Segue
//! `prototipo/telas/2-ventoinhas.png`.
//!
//! A janela só pede — o serviço valida, grava e confirma. Nada aqui é
//! marcado como ativo antes da confirmação: o clique entra como
//! pendente e o destaque aparece quando o `Status` muda.

use std::time::Instant;

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use nc_core::fans::{CURVE_TEMPS_C, FanPair, FanSpec, MODE_AUTO, MODE_CURVE, MODE_FIXED};
use nc_core::{VALID_CPU_FAN, VALID_CPU_TEMP, VALID_GPU_FAN, VALID_GPU_TEMP};

use crate::bus::{BusCmd, CmdTx};
use crate::fmt;
use crate::layout;
use crate::state::{Screen, UiState};
use crate::theme;
use crate::widgets;

const T_MIN: f32 = 35.0;
const T_MAX: f32 = 95.0;
/// Folga no topo do gráfico para o ponto de 100 % não sair cortado.
const TOP_PAD: f32 = 10.0;
/// Altura mínima do cartão de cada ventoinha; em janela alta ele
/// cresce para usar o espaço (os dois dividem a tela no retrato).
const CARD_H: f32 = 330.0;
/// Altura mínima da linha de presets; o texto manda no resto.
const PRESET_H_MIN: f32 = 62.0;

/// A frase da proteção, quebrada na largura da tela.
const NOTA_PROTECAO: &str = "Proteção: acima de 95 °C na CPU ou 90 °C na GPU sem resfriamento suficiente, as ventoinhas vão a 100%, em qualquer preset.";

pub fn draw(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx) {
    let w = ui.available_width();
    let visible_h = ui.clip_rect().height();
    let up = st.service_up(Instant::now());
    let portrait = visible_h > w;
    let rows = if portrait { 2.0 } else { 1.0 };

    // Alturas medidas do texto: a linha de presets cresce quando a
    // descrição quebra (item 22) e a nota de proteção idem.
    let preset_h = preset_row_height(ui, st, w);
    let note_gal = ui
        .painter()
        .layout(NOTA_PROTECAO.into(), theme::font(13.0), theme::ROTULO, w);
    let note_h = note_gal.size().y + 8.0;
    let save_h = 30.0;

    // Os cartões dividem a altura que sobra — em janela alta o gráfico
    // cresce junto (item 27); abaixo do mínimo, a tela rola.
    let spare = visible_h - preset_h - save_h - note_h - 8.0 - layout::GAP * (rows + 2.0);
    let card_h = (spare / rows).max(CARD_H);
    let needed = preset_h
        + layout::GAP
        + rows * card_h
        + (rows - 1.0) * layout::GAP
        + layout::GAP
        + save_h
        + 8.0
        + note_h;
    let (rect, _) = ui.allocate_exact_size(vec2(w, needed.max(visible_h)), Sense::hover());
    let at =
        |x: f32, y: f32, cw: f32, ch: f32| Rect::from_min_size(rect.min + vec2(x, y), vec2(cw, ch));

    preset_row(ui, st, cmd, at(0.0, 0.0, w, preset_h), up);
    let mut y = preset_h + layout::GAP;

    let card_w = if portrait { w } else { (w - layout::GAP) / 2.0 };
    fan_card(ui, st, cmd, at(0.0, y, card_w, card_h), Fan::Cpu, up);
    let gpu_r = if portrait {
        at(0.0, y + card_h + layout::GAP, card_w, card_h)
    } else {
        at(card_w + layout::GAP, y, card_w, card_h)
    };
    fan_card(ui, st, cmd, gpu_r, Fan::Gpu, up);
    y += rows * card_h + (rows - 1.0) * layout::GAP + layout::GAP;

    save_row(ui, st, cmd, at(0.0, y, w, save_h), up);
    ui.painter().galley(
        pos2(rect.left(), rect.top() + y + save_h + 8.0),
        note_gal,
        theme::ROTULO,
    );
}

/// (id, nome, descrição, de-fábrica) de cada preset conhecido.
fn preset_list(st: &UiState) -> Vec<(String, String, String, bool)> {
    if st.presets.is_empty() {
        // Antes do primeiro ListPresets, os de fábrica (desativados).
        nc_core::fans::builtin_presets()
            .iter()
            .map(|p| (p.id.clone(), p.name.clone(), desc_of(&p.id), p.builtin))
            .collect()
    } else {
        st.presets
            .iter()
            .map(|p| (p.id.clone(), p.name.clone(), desc_of(&p.id), p.builtin))
            .collect()
    }
}

/// A altura da linha de presets vem do texto (item 22): a descrição
/// quebrada na largura da célula define a altura, igual nos cinco.
fn preset_row_height(ui: &Ui, st: &UiState, w: f32) -> f32 {
    let presets = preset_list(st);
    let n = presets.len().max(1) as f32;
    let cell_w = ((w - layout::GAP * (n - 1.0)) / n - 24.0).max(60.0);
    let mut desc_h = 0.0f32;
    for (_, _, desc, _) in &presets {
        let g = ui
            .painter()
            .layout(desc.clone(), theme::font(12.0), theme::ROTULO, cell_w);
        desc_h = desc_h.max(g.size().y);
    }
    // 10 do topo + ~16 do nome + 6 + descrição + 10 da base.
    (42.0 + desc_h).max(PRESET_H_MIN)
}

/// A linha de cartões de preset dentro de `r`.
fn preset_row(ui: &Ui, st: &mut UiState, cmd: &CmdTx, r: Rect, up: bool) {
    let presets = preset_list(st);
    let n = presets.len();
    let cells = layout::columns(r.left(), r.width(), n.max(1), layout::GAP);
    let pui = ui.painter();
    for (cell, (id, name, desc, builtin)) in cells.iter().zip(presets) {
        let r = Rect::from_min_size(pos2(cell.x, r.top()), vec2(cell.w, r.height()));
        let ativo = st
            .status
            .as_ref()
            .is_some_and(|s| s.preset.eq_ignore_ascii_case(&name));
        let pendente = st
            .pending
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(&name));
        let resp = ui.interact(
            r,
            ui.scope_id().with("preset").with(&id),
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
        pui.rect(r, 12.0, bg, Stroke::new(1.0, borda), StrokeKind::Outside);
        let inner = r.shrink2(vec2(12.0, 0.0));
        let nome_cor = if ativo { theme::TEXTO } else { theme::ROTULO };
        pui.text(
            pos2(inner.left(), inner.top() + 10.0),
            Align2::LEFT_TOP,
            &name,
            theme::bold(14.0),
            nome_cor,
        );
        let gal = pui.layout(
            if pendente {
                "Aplicando…".into()
            } else {
                desc.clone()
            },
            theme::font(12.0),
            theme::ROTULO.linear_multiply(0.8),
            inner.width(),
        );
        pui.galley(pos2(inner.left(), inner.top() + 32.0), gal, theme::ROTULO);
        // Preset do usuário pode ser apagado (× no canto); os de
        // fábrica, nunca.
        if !builtin && up {
            let xr =
                Rect::from_center_size(pos2(r.right() - 14.0, r.top() + 14.0), vec2(16.0, 16.0));
            let xresp = ui.interact(xr, ui.scope_id().with("del").with(&id), Sense::click());
            pui.text(
                xr.center(),
                Align2::CENTER_CENTER,
                "×",
                theme::font(13.0),
                if xresp.hovered() {
                    theme::CRITICO
                } else {
                    theme::ROTULO
                },
            );
            if xresp.clicked() {
                let _ = cmd.send(BusCmd::DeletePreset(id.clone()));
                st.refused = None;
            }
        }
        if resp.clicked() && up {
            st.pending = Some(name);
            st.refused = None;
            let _ = cmd.send(BusCmd::SetPreset(id));
        }
    }
}

fn desc_of(id: &str) -> String {
    match id {
        "automatico" => "Controle do próprio notebook".into(),
        "silencioso" => "Menos ruído, aquece mais".into(),
        "equilibrado" => "Para o dia a dia".into(),
        "jogo" => "Resfria antes de esquentar".into(),
        "maximo" => "Tudo em 100%".into(),
        _ => "Preset salvo por você".into(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fan {
    Cpu,
    Gpu,
}

fn spec(cfg: &FanPair, f: Fan) -> &FanSpec {
    match f {
        Fan::Cpu => &cfg.cpu,
        Fan::Gpu => &cfg.gpu,
    }
}

fn spec_mut(cfg: &mut FanPair, f: Fan) -> &mut FanSpec {
    match f {
        Fan::Cpu => &mut cfg.cpu,
        Fan::Gpu => &mut cfg.gpu,
    }
}

fn fan_card(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx, r: Rect, fan: Fan, up: bool) {
    ui.painter().rect(
        r,
        12.0,
        theme::CARD,
        Stroke::new(1.0, theme::BORDA),
        StrokeKind::Outside,
    );
    let inner = r.shrink(layout::PAD);
    let p = ui.painter_at(r);
    let (titulo, cor, tele_ok, rpm, temp_mc, req_pct, curve_mc) = dados(st, fan, up);

    // Controle segmentado: Automático | Curva | Fixo. Clique só pede —
    // o modo novo aparece quando o serviço confirmar via GetFanConfig.
    let cfg = st.draft.as_ref().or(st.fan_cfg.as_ref()).cloned();
    let modo = cfg
        .as_ref()
        .map(|c| spec(c, fan).mode.clone())
        .unwrap_or_else(|| MODE_AUTO.into());
    // Largura medida do texto dos botões — "Automático" não corta.
    let p0 = ui.painter();
    let seg_one = [
        (MODE_AUTO, "Automático"),
        (MODE_CURVE, "Curva"),
        (MODE_FIXED, "Fixo"),
    ]
    .iter()
    .map(|(_, l)| {
        p0.layout_no_wrap(l.to_string(), theme::font(12.0), theme::TEXTO)
            .size()
            .x
            + 16.0
    })
    .fold(0.0f32, f32::max);
    let titulo_gal = p0.layout_no_wrap(titulo.to_string(), theme::bold(15.0), theme::TEXTO);
    // Cartão estreito: o segmentado desce uma linha em vez de cobrir o título.
    let mesmo_row = titulo_gal.size().x + 12.0 + seg_one * 3.0 <= inner.width();
    let seg_top = if mesmo_row {
        inner.top() - 4.0
    } else {
        inner.top() + 26.0
    };
    let seg = Rect::from_min_max(
        pos2(inner.right() - seg_one * 3.0, seg_top),
        pos2(inner.right(), seg_top + 28.0),
    );
    p.galley(inner.left_top(), titulo_gal, theme::TEXTO);
    segmented(ui, st, cmd, seg, &modo, fan, cfg.as_ref(), up);

    // Ícone + RPM + nota, como o protótipo.
    let topo = if mesmo_row { 34.0 } else { 62.0 };
    let icon_r = Rect::from_min_size(pos2(inner.left(), inner.top() + topo), vec2(64.0, 64.0));
    widgets::icon(&p, Screen::Fans, icon_r, cor);
    let x0 = icon_r.right() + 12.0;
    let yv = inner.top() + topo + 10.0;
    match rpm {
        Some(rpm) => {
            let gal = p.layout_no_wrap(fmt::thousands(rpm), theme::bold(30.0), theme::TEXTO);
            let base = yv + gal.size().y;
            let w_rpm = gal.size().x;
            p.galley(pos2(x0, yv), gal, theme::TEXTO);
            // "RPM" na mesma linha de base do número: a fonte menor tem
            // menos descida, cerca de 0,29 da diferença de tamanho.
            p.text(
                pos2(x0 + w_rpm + 6.0, base - 5.0),
                Align2::LEFT_BOTTOM,
                "RPM",
                theme::font(13.0),
                theme::ROTULO,
            );
            // Quando a curva usou outra temperatura que a exibida
            // (mediana/histerese), diz com quantos graus o pedido saiu.
            let nota = match (req_pct, temp_mc, tele_ok) {
                (Some(req), Some(t), true) => match curve_mc {
                    Some(c) if (c - t).abs() >= 1000 => {
                        format!("{req}% de velocidade, calculado com {} °C", c / 1000)
                    }
                    _ => format!(
                        "{req}% de velocidade, {} a {} °C",
                        nome_curto(fan),
                        t / 1000
                    ),
                },
                _ if !up => "Indisponível".into(),
                _ => nome_curto(fan).into(),
            };
            p.text(
                pos2(x0, yv + 38.0),
                Align2::LEFT_TOP,
                nota,
                theme::font(13.0),
                theme::ROTULO,
            );
        }
        None => {
            p.text(
                pos2(x0, yv),
                Align2::LEFT_TOP,
                if up {
                    "Indisponível"
                } else {
                    "Serviço parado"
                },
                theme::bold(22.0),
                theme::ROTULO,
            );
        }
    }

    // Gráfico da curva / linha do fixo / apagado no automático.
    let chart = Rect::from_min_size(
        pos2(inner.left(), inner.top() + topo + 78.0),
        vec2(inner.width(), inner.height() - topo - 78.0 - 40.0),
    );
    curve_chart(
        ui,
        st,
        cmd,
        chart,
        fan,
        cfg.as_ref(),
        temp_mc,
        tele_ok && up,
        cor,
    );
    // Legenda quebrada na largura do cartão — nunca cortada.
    let cap = match modo.as_str() {
        MODE_CURVE => "Arraste os pontos para definir a velocidade em cada temperatura.",
        MODE_FIXED => "Arraste para definir a velocidade fixa.",
        _ => "No automático, o firmware do notebook controla esta ventoinha.",
    };
    let gal = p.layout(cap.into(), theme::font(12.0), theme::ROTULO, inner.width());
    p.galley(
        pos2(inner.left(), inner.bottom() - 22.0),
        gal,
        theme::ROTULO,
    );
}

fn nome_curto(f: Fan) -> &'static str {
    match f {
        Fan::Cpu => "CPU",
        Fan::Gpu => "GPU",
    }
}

#[allow(clippy::type_complexity)]
fn dados(
    st: &UiState,
    fan: Fan,
    up: bool,
) -> (
    &'static str,
    Color32,
    bool,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
) {
    let t = st.tele.as_ref().filter(|_| up);
    let (titulo, cor) = match fan {
        Fan::Cpu => ("Ventoinha da CPU", theme::CPU),
        Fan::Gpu => ("Ventoinha da GPU", theme::GPU),
    };
    let (rmask, tmask) = match fan {
        Fan::Cpu => (VALID_CPU_FAN, VALID_CPU_TEMP),
        Fan::Gpu => (VALID_GPU_FAN, VALID_GPU_TEMP),
    };
    let rpm = t.and_then(|t| {
        (t.valid_mask & rmask != 0).then_some(match fan {
            Fan::Cpu => t.cpu_fan_rpm,
            Fan::Gpu => t.gpu_fan_rpm,
        })
    });
    let temp = t.and_then(|t| {
        (t.valid_mask & tmask != 0).then_some(match fan {
            Fan::Cpu => t.cpu_temp_mc,
            Fan::Gpu => t.gpu_temp_mc,
        })
    });
    let req = t.map(|t| match fan {
        Fan::Cpu => t.req_cpu_pct,
        Fan::Gpu => t.req_gpu_pct,
    });
    // Temperatura que a curva usou (mediana + histerese) — exibida
    // quando difere da leitura crua.
    let curve = t.and_then(|t| {
        let v = match fan {
            Fan::Cpu => t.curve_cpu_mc,
            Fan::Gpu => t.curve_gpu_mc,
        };
        (v > 0).then_some(v)
    });
    (titulo, cor, t.is_some(), rpm, temp, req, curve)
}

/// Controle segmentado do modo. `pending` visual: sem destaque novo
/// até `fan_cfg`/`draft` refletirem o modo pedido.
#[allow(clippy::too_many_arguments)]
fn segmented(
    ui: &mut Ui,
    st: &mut UiState,
    cmd: &CmdTx,
    r: Rect,
    modo: &str,
    fan: Fan,
    cfg: Option<&FanPair>,
    up: bool,
) {
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, theme::FUNDO);
    let segs = [
        (MODE_AUTO, "Automático"),
        (MODE_CURVE, "Curva"),
        (MODE_FIXED, "Fixo"),
    ];
    let w = r.width() / 3.0;
    for (i, (m, label)) in segs.iter().enumerate() {
        let sr = Rect::from_min_size(pos2(r.left() + i as f32 * w, r.top()), vec2(w, r.height()));
        let resp = ui.interact(
            sr,
            ui.scope_id()
                .with("modo")
                .with(*m)
                // Dois cartões com o mesmo `r.left()` (retrato) não
                // podem colidir — a ventoinha entra no id.
                .with(fan as u8)
                .with(r.left() as i64),
            if up { Sense::click() } else { Sense::hover() },
        );
        if *m == modo {
            p.rect_filled(sr.shrink(2.0), 5.0, theme::CARD2);
        }
        p.text(
            sr.center(),
            Align2::CENTER_CENTER,
            *label,
            theme::font(12.0),
            if *m == modo {
                theme::DESTAQUE
            } else {
                theme::ROTULO
            },
        );
        if resp.clicked()
            && *m != modo
            && let Some(mut novo) = cfg.cloned().or_else(|| {
                Some(FanPair {
                    cpu: FanSpec::auto(),
                    gpu: FanSpec::auto(),
                })
            })
        {
            let s = spec_mut(&mut novo, fan);
            *s = match *m {
                MODE_CURVE => FanSpec::curve(default_curve(fan)),
                MODE_FIXED => FanSpec::fixed(50),
                _ => FanSpec::auto(),
            };
            st.draft = Some(novo.clone());
            st.refused = None;
            let _ = cmd.send(BusCmd::SetFanConfig(Box::new(novo)));
        }
    }
}

fn default_curve(fan: Fan) -> [u8; 6] {
    // Ao ligar a Curva pela primeira vez, parte do Equilibrado.
    match fan {
        Fan::Cpu => [30, 38, 48, 62, 82, 100],
        Fan::Gpu => [36, 45, 52, 65, 85, 100],
    }
}

/// Gráfico de curva com pontos arrastáveis; no Fixo, uma linha
/// horizontal arrastável; no Automático, desenhado apagado.
#[allow(clippy::too_many_arguments)]
fn curve_chart(
    ui: &mut Ui,
    st: &mut UiState,
    cmd: &CmdTx,
    r: Rect,
    fan: Fan,
    cfg: Option<&FanPair>,
    temp_mc: Option<i64>,
    vivo: bool,
    cor: Color32,
) {
    let p = ui.painter_at(r);
    let label_w = 34.0;
    let label_h = 15.0;
    // Eixo de 35 a 95 °C, folga em cima para o ponto de 100 % não
    // sair cortado e duas linhas embaixo: rótulos e o "agora" —
    // tudo dentro do clip do gráfico.
    let head = TOP_PAD;
    let plot = Rect::from_min_max(
        pos2(r.left() + label_w + 4.0, r.top() + 4.0),
        pos2(r.right() - 10.0, r.bottom() - label_h * 2.0 - 8.0),
    );
    let x_of = |t_c: f32| plot.left() + (t_c - T_MIN) / (T_MAX - T_MIN) * plot.width();
    let y_of = |pct: f32| plot.bottom() - pct / 100.0 * (plot.height() - head);

    // Grade e rótulos.
    for pct in [0.0, 25.0, 50.0, 75.0, 100.0] {
        let y = y_of(pct);
        p.hline(
            plot.left()..=plot.right(),
            y,
            Stroke::new(1.0, theme::TRILHO.linear_multiply(0.4)),
        );
        p.text(
            pos2(r.left(), y),
            Align2::LEFT_CENTER,
            format!("{}%", pct as i32),
            theme::font(10.0),
            theme::ROTULO,
        );
    }
    for t in CURVE_TEMPS_C {
        let x = x_of(t as f32);
        p.text(
            pos2(x, plot.bottom() + 2.0),
            Align2::CENTER_TOP,
            format!("{t}°C"),
            theme::font(10.0),
            theme::ROTULO,
        );
    }

    let modo = cfg.map(|c| spec(c, fan).mode.clone()).unwrap_or_default();
    let apagado = modo != MODE_CURVE;
    let spec = cfg.map(|c| spec(c, fan));

    // Marcador da temperatura atual (linha tracejada + "agora" na
    // segunda linha abaixo do eixo, sempre dentro da área visível).
    if let Some(t) = temp_mc.filter(|_| vivo) {
        let x = x_of((t as f32 / 1000.0).clamp(T_MIN, T_MAX));
        let mut y = plot.top();
        while y < plot.bottom() {
            p.vline(
                x,
                y..=(y + 4.0).min(plot.bottom()),
                Stroke::new(1.0, theme::ROTULO),
            );
            y += 8.0;
        }
        let label = format!("{}° agora", t / 1000);
        let lw = p
            .layout_no_wrap(label.clone(), theme::font(10.0), theme::ROTULO)
            .size()
            .x;
        // Encostado numa borda, o texto é ancorado por ela — nunca sai.
        let (ax, align) = if x + lw / 2.0 > plot.right() {
            (plot.right(), Align2::RIGHT_TOP)
        } else if x - lw / 2.0 < plot.left() {
            (plot.left(), Align2::LEFT_TOP)
        } else {
            (x, Align2::CENTER_TOP)
        };
        p.text(
            pos2(ax, plot.bottom() + label_h + 6.0),
            align,
            label,
            theme::font(10.0),
            theme::ROTULO,
        );
    }

    match modo.as_str() {
        MODE_CURVE => {
            if let Some(FanSpec { curve, .. }) = spec.filter(|s| s.curve.len() == 6) {
                desenha_curva(ui, st, cmd, plot, x_of, y_of, curve.to_vec(), fan, cor);
            }
        }
        MODE_FIXED => {
            let pct = spec.map(|s| s.fixed_pct).unwrap_or(0);
            desenha_fixo(ui, st, cmd, plot, y_of, pct, fan, cor);
        }
        _ => {
            if apagado {
                p.text(
                    plot.center(),
                    Align2::CENTER_CENTER,
                    "Firmware no controle",
                    theme::font(14.0),
                    theme::ROTULO,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn desenha_curva(
    ui: &mut Ui,
    st: &mut UiState,
    cmd: &CmdTx,
    plot: Rect,
    x_of: impl Fn(f32) -> f32,
    y_of: impl Fn(f32) -> f32,
    curve: Vec<u8>,
    fan: Fan,
    cor: Color32,
) {
    let p = ui.painter_at(plot);
    let pts: Vec<Pos2> = curve
        .iter()
        .enumerate()
        .map(|(i, &v)| pos2(x_of(CURVE_TEMPS_C[i] as f32), y_of(v as f32)))
        .collect();
    // Área preenchida sob a curva, de borda a borda. Malha em vez de
    // polígono: a curva pode ser côncava.
    let mut topo = vec![pos2(plot.left(), pts[0].y)];
    topo.extend(pts.iter());
    topo.push(pos2(plot.right(), pts[5].y));
    let mut area = egui::Mesh::default();
    for (i, pt) in topo.iter().enumerate() {
        area.colored_vertex(*pt, cor.linear_multiply(0.12));
        area.colored_vertex(pos2(pt.x, plot.bottom()), cor.linear_multiply(0.12));
        if i > 0 {
            let b = 2 * i as u32;
            area.add_triangle(b - 2, b - 1, b);
            area.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(egui::Shape::mesh(area));
    // Linha até a borda direita como no protótipo.
    p.line_segment(
        [pts[5], pos2(plot.right(), pts[5].y)],
        Stroke::new(2.0, cor),
    );
    for w in pts.windows(2) {
        p.line_segment([w[0], w[1]], Stroke::new(2.0, cor));
    }
    p.line_segment([pos2(plot.left(), pts[0].y), pts[0]], Stroke::new(2.0, cor));
    // Pontos arrastáveis.
    for (i, pt) in pts.iter().enumerate() {
        let resp = ui.interact(
            Rect::from_center_size(*pt, vec2(18.0, 18.0)),
            ui.scope_id()
                .with("pt")
                .with(i)
                .with(fan as u8)
                .with(plot.left() as i64),
            Sense::drag(),
        );
        p.circle(*pt, 5.0, theme::CARD, Stroke::new(2.0, cor));
        p.circle_filled(*pt, 3.0, cor);
        if resp.dragged()
            && let Some(py) = ui.ctx().input(|i| i.pointer.latest_pos()).map(|p| p.y)
        {
            st.dragging = true;
            if let Some(mut d) = st.draft.clone().or_else(|| st.fan_cfg.clone()) {
                let novo_y = py.clamp(plot.top(), plot.bottom());
                let pct =
                    ((plot.bottom() - novo_y) / (plot.height() - TOP_PAD) * 100.0).round() as i64;
                let s = spec_mut(&mut d, fan);
                if s.curve.len() == 6 {
                    // Monotônica e dentro de 20..=100 (regra 2): o ponto
                    // é preso entre os vizinhos.
                    let lo = if i > 0 { s.curve[i - 1] } else { 20 } as i64;
                    let hi = if i < 5 { s.curve[i + 1] } else { 100 } as i64;
                    let v = pct.clamp(lo.max(20), hi.min(100)) as u8;
                    if s.curve[i] != v {
                        s.curve[i] = v;
                        st.draft = Some(d);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
        if resp.drag_stopped() {
            st.dragging = false;
            if let Some(d) = st.draft.clone() {
                st.refused = None;
                let _ = cmd.send(BusCmd::SetFanConfig(Box::new(d)));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn desenha_fixo(
    ui: &mut Ui,
    st: &mut UiState,
    cmd: &CmdTx,
    plot: Rect,
    y_of: impl Fn(f32) -> f32,
    pct: u8,
    fan: Fan,
    cor: Color32,
) {
    let p = ui.painter_at(plot);
    let y = y_of(pct as f32);
    p.line_segment(
        [pos2(plot.left(), y), pos2(plot.right(), y)],
        Stroke::new(2.0, cor),
    );
    let center = pos2(plot.center().x, y);
    let resp = ui.interact(
        Rect::from_center_size(center, vec2(22.0, 22.0)),
        ui.scope_id()
            .with("fixo")
            .with(fan as u8)
            .with(plot.left() as i64),
        Sense::drag(),
    );
    p.circle(center, 6.0, theme::CARD, Stroke::new(2.0, cor));
    p.circle_filled(center, 4.0, cor);
    p.text(
        // Abaixo da linha, para ela não riscar o número.
        pos2(center.x + 14.0, center.y + 4.0),
        Align2::LEFT_TOP,
        format!("{pct}%"),
        theme::bold(13.0),
        cor,
    );
    if resp.dragged()
        && let Some(py) = ui.ctx().input(|i| i.pointer.latest_pos()).map(|p| p.y)
    {
        st.dragging = true;
        if let Some(mut d) = st.draft.clone().or_else(|| st.fan_cfg.clone()) {
            let novo_y = py.clamp(plot.top(), plot.bottom());
            let v = (((plot.bottom() - novo_y) / (plot.height() - TOP_PAD) * 100.0).round() as i64)
                .clamp(20, 100) as u8;
            let s = spec_mut(&mut d, fan);
            if s.fixed_pct != v {
                s.fixed_pct = v;
                st.draft = Some(d);
            }
        }
        ui.ctx().request_repaint();
    }
    if resp.drag_stopped() {
        st.dragging = false;
        if let Some(d) = st.draft.clone() {
            st.refused = None;
            let _ = cmd.send(BusCmd::SetFanConfig(Box::new(d)));
        }
    }
}

/// Campo de nome + "Salvar como preset" dentro de `r`.
fn save_row(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx, r: Rect, up: bool) {
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(r));
    row.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut st.save_name)
                .hint_text("Nome do preset")
                .desired_width((r.width() * 0.25).min(260.0)),
        );
        let botao = ui.add_enabled(
            up && !st.save_name.trim().is_empty(),
            egui::Button::new(egui::RichText::new("Salvar como preset").color(theme::TEXTO)),
        );
        if botao.clicked()
            && let Some(cfg) = st.fan_cfg.clone()
        {
            st.refused = None;
            let _ = cmd.send(BusCmd::SavePreset(
                st.save_name.trim().into(),
                Box::new(cfg),
            ));
            st.save_name.clear();
        }
    });
}
