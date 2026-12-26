//! Tela Bateria (M4): desenho da carga com a linha do limite de 80%,
//! cartão "Cuidados" (limite, USB desligado, calibração) e "Saúde".
//! Os valores de controle vêm do `GetDevices` do serviço — a janela
//! não lê `$NS`; os dados de `BAT1` são leitura local (regra 4).

use std::time::Instant;

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::bus::{BusCmd, CmdTx};
use crate::layout;
use crate::state::UiState;
use crate::theme;
use crate::widgets;

/// Cartões da tela, encadeados de cima para baixo com `GAP` entre eles.
fn stack(ui: &mut Ui, h: f32) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    ui.add_space(layout::GAP);
    r
}

pub fn draw(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx) {
    let w = ui.available_width();
    // Janela estreita: os cartões empilham em vez de dividir — a
    // linha de Cuidados precisa de ~500 px para texto + controle.
    if w >= 940.0 {
        let top_h = 316.0;
        let top = stack(ui, top_h);
        let cols = layout::columns(top.left(), w, 2, layout::GAP);
        let bat_r = Rect::from_min_size(pos2(cols[0].x, top.top()), vec2(cols[0].w, top_h));
        let cuid_r = Rect::from_min_size(pos2(cols[1].x, top.top()), vec2(cols[1].w, top_h));
        battery_card(ui, bat_r, st);
        cuidados_card(ui, cuid_r, st, cmd);
    } else {
        let bat_r = stack(ui, 246.0);
        let cuid_r = stack(ui, 236.0);
        battery_card(ui, bat_r, st);
        cuidados_card(ui, cuid_r, st, cmd);
    }
    let saude = stack(ui, 118.0);
    saude_card(ui, saude, st);
    confirm_dialog(ui.ctx(), st, cmd);
}

// ---------- desenho da bateria ----------

fn battery_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);

    let cap = st.local.battery.capacity_pct;
    let limiter = st
        .devices
        .as_ref()
        .and_then(|d| d.battery_limit.known.then_some(d.battery_limit.value == 1));
    let calibrando = st
        .devices
        .as_ref()
        .is_some_and(|d| d.calibrating.known && d.calibrating.value == 1);
    let on_ac = st
        .devices
        .as_ref()
        .map(|d| d.power_source.as_str())
        .or(st.status.as_ref().map(|s| s.power_source.as_str()));

    // A bateria desenhada ocupa o centro do cartão, com a legenda embaixo.
    let bw = (inner.width() * 0.62).min(360.0);
    let bh = 120.0;
    let brect = Rect::from_center_size(inner.center(), vec2(bw, bh));
    // Corpo e terminal.
    p.rect(
        brect,
        10.0,
        theme::CARD2,
        Stroke::new(1.5, theme::BORDA),
        StrokeKind::Outside,
    );
    p.rect_filled(
        Rect::from_center_size(
            pos2(brect.right() + 5.0, brect.center().y),
            vec2(8.0, bh * 0.3),
        ),
        3.0,
        theme::BORDA,
    );
    // A porcentagem fica no meio da parte cheia, como no protótipo. Com
    // pouca carga não caberia ali: volta para o meio da bateria.
    let mut pct_x = brect.center().x;
    // Preenchimento na cor da carga (verde do protótipo acima de 20%).
    if let Some(c) = cap {
        let f = (c as f32 / 100.0).clamp(0.0, 1.0);
        let fill = Rect::from_min_size(
            brect.min + vec2(4.0, 4.0),
            vec2((brect.width() - 8.0) * f, bh - 8.0),
        );
        let cor = if f <= 0.2 {
            theme::CRITICO
        } else {
            Color32::from_rgb(0x3f, 0xa9, 0x4e)
        };
        p.rect_filled(fill, 7.0, cor);
        if fill.width() >= 110.0 {
            pct_x = fill.center().x;
        }
    }
    // Linha tracejada do limite de 80% — só com o limite ligado
    // (DESIGN: desligado, a linha some).
    if limiter == Some(true) {
        let x = brect.left() + 4.0 + (brect.width() - 8.0) * 0.8;
        let mut y = brect.top() - 26.0;
        while y < brect.bottom() + 6.0 {
            p.line_segment(
                [pos2(x, y), pos2(x, (y + 5.0).min(brect.bottom() + 6.0))],
                Stroke::new(1.5, theme::ROTULO),
            );
            y += 9.0;
        }
        p.text(
            pos2(x, brect.top() - 30.0),
            Align2::CENTER_BOTTOM,
            "Limite de 80%",
            theme::font(13.0),
            theme::ROTULO,
        );
    }
    // Porcentagem grande dentro do corpo.
    p.text(
        pos2(pct_x, brect.center().y),
        Align2::CENTER_CENTER,
        cap.map(|c| format!("{c}%"))
            .unwrap_or_else(|| "Indisponível".into()),
        theme::bold(34.0),
        theme::TEXTO,
    );

    // Legenda sob o desenho, no formato "Na tomada, carga parada no limite".
    let legenda = if calibrando {
        match on_ac {
            // Descarregar na tomada assusta quem olha: diga que é normal.
            Some("ac") => match st.local.battery.situacao() {
                "descarregando" => {
                    "Calibrando: descarregando na tomada, como esperado. Não tire da tomada.".into()
                }
                "" => "Calibrando a bateria. Não tire da tomada.".into(),
                s => format!("Calibrando: {s}. Não tire da tomada."),
            },
            _ => "Ligue na tomada para continuar a calibração.".to_string(),
        }
    } else {
        let b = &st.local.battery;
        match (on_ac, b.situacao()) {
            (Some("ac"), _) if limiter == Some(true) && b.parada_no_limite() => {
                "Na tomada, carga parada no limite".into()
            }
            (Some("ac"), "") => "Na tomada".into(),
            (Some("ac"), s) => format!("Na tomada, {s}"),
            (Some("battery"), _) => "Na bateria".into(),
            (_, s) => s.to_string(),
        }
    };
    p.text(
        pos2(inner.center().x, inner.bottom() - 4.0),
        Align2::CENTER_BOTTOM,
        legenda,
        theme::font(14.0),
        theme::ROTULO,
    );
}

// ---------- Cuidados ----------

fn cuidados_card(ui: &mut Ui, cell: Rect, st: &mut UiState, cmd: &CmdTx) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Cuidados",
        theme::bold(16.0),
        theme::TEXTO,
    );

    let dev = st.devices.as_ref();
    let up = st.service_up(Instant::now());
    let calibrando = dev.is_some_and(|d| d.calibrating.known && d.calibrating.value == 1);
    let on_ac = dev.map(|d| d.power_source.as_str()) == Some("ac");

    // Três linhas dividem o resto do cartão por igual.
    let rows_top = inner.top() + 26.0;
    let row_h = (inner.bottom() - rows_top) / 3.0;
    let row = |i: usize| {
        Rect::from_min_size(
            pos2(inner.left(), rows_top + i as f32 * row_h),
            vec2(inner.width(), row_h),
        )
    };

    // 1. Limitar carga em 80% — bloqueado durante a calibração.
    let lim_on = dev.and_then(|d| d.battery_limit.known.then_some(d.battery_limit.value == 1));
    let lim_desc = if calibrando {
        "Bloqueado enquanto a calibração roda.".to_string()
    } else if dev.is_some_and(|d| !d.battery_limit.known) {
        dev.map(|d| d.battery_limit.reason.clone())
            .unwrap_or_else(|| "Não foi possível ler.".into())
    } else {
        "Preserva a bateria de quem usa muito na tomada.".to_string()
    };
    let ctrl = widgets::setting_row(ui, row(0), "Limitar carga em 80%", &lim_desc, 44.0);
    let tr = Rect::from_center_size(ctrl.center(), vec2(44.0, 24.0));
    if widgets::toggle(ui, tr, lim_on, up && !calibrando, "limite") {
        st.refused = None;
        let _ = cmd.send(BusCmd::SetBatteryLimit(!lim_on.unwrap_or(false)));
    }

    // 2. Carga USB desligado: Não | 10% | 20% | 30%. -1 = desconhecido
    // → nenhum botão marcado (DESIGN), e a escolha continua possível.
    let usb = dev.and_then(|d| d.usb_charging.known.then_some(d.usb_charging.value));
    let usb_sel = usb.and_then(|v| match v {
        0 => Some("Não"),
        10 => Some("10%"),
        20 => Some("20%"),
        30 => Some("30%"),
        _ => None,
    });
    let usb_desc = if dev.is_some_and(|d| !d.usb_charging.known) {
        "Não foi possível ler o nível atual."
    } else {
        "Para quando a bateria chegar ao nível escolhido."
    };
    let ctrl = widgets::setting_row(
        ui,
        row(1),
        "Carregar pela USB com o notebook desligado",
        usb_desc,
        240.0,
    );
    let segs = [("Não", up), ("10%", up), ("20%", up), ("30%", up)];
    if let Some(label) = widgets::segmented(ui, ctrl, &segs, usb_sel, "", true) {
        let level = match label.as_str() {
            "Não" => 0,
            "10%" => 10,
            "20%" => 20,
            _ => 30,
        };
        st.refused = None;
        let _ = cmd.send(BusCmd::SetUsbCharging(level));
    }

    // 3. Calibração: botão "Calibrar" (com confirmação) ou, em
    // andamento, estado + "Parar" — sempre disponível (regra: parar
    // grava 0 até na bateria).
    let (desc, botao) = if calibrando {
        (
            if on_ac {
                format!(
                    "Calibrando a bateria. Não tire da tomada ({}).",
                    st.local
                        .battery
                        .capacity_pct
                        .map(|c| format!("{c}%"))
                        .unwrap_or_else(|| "carga desconhecida".into())
                )
            } else {
                "Ligue na tomada para continuar a calibração.".into()
            },
            "Parar",
        )
    } else {
        (
            "Carrega, descarrega e recarrega por completo. Leva horas e precisa ficar na tomada."
                .to_string(),
            "Calibrar",
        )
    };
    let ctrl = widgets::setting_row(ui, row(2), "Calibrar bateria", &desc, 90.0);
    let br = Rect::from_center_size(ctrl.center(), vec2(90.0, 32.0));
    if widgets::button(ui, br, botao, up) {
        st.refused = None;
        if calibrando {
            let _ = cmd.send(BusCmd::StopCalibration);
        } else {
            st.calib_confirm = true;
        }
    }
}

// ---------- Saúde ----------

fn saude_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Saúde",
        theme::bold(16.0),
        theme::TEXTO,
    );

    let b = &st.local.battery;
    let inv = || "Indisponível".to_string();
    // Capacidade em mAh (o notebook informa µAh), e não em Wh (DESIGN).
    let cap_note = match (b.charge_full_uah, b.charge_full_design_uah) {
        (Some(a), Some(d)) if d > 0 => {
            format!("{:.0} de {:.0} mAh", a as f64 / 1000.0, d as f64 / 1000.0)
        }
        _ => String::new(),
    };
    let cap_pct = match (b.charge_full_uah, b.charge_full_design_uah) {
        (Some(a), Some(d)) if d > 0 => format!("{}%", (100.0 * a as f64 / d as f64).round() as i64),
        _ => inv(),
    };
    // Potência = corrente × tensão, com a direção explicada (DESIGN).
    let (pot, pot_note) = match (b.current_now_ua, b.voltage_now_uv) {
        (Some(i), Some(v)) => {
            let w = (i as f64 * v as f64) / 1e12;
            (
                format!("{:.1} W", w.abs()).replace('.', ","),
                b.situacao().to_string(),
            )
        }
        _ => (inv(), String::new()),
    };
    let tensao = b
        .voltage_now_uv
        .map(|v| format!("{:.1} V", v as f64 / 1e6).replace('.', ","))
        .unwrap_or_else(inv);

    let cols = layout::columns(inner.left(), inner.width(), 4, layout::GAP_BAR_X);
    let dados = [
        ("Capacidade atual", cap_pct, cap_note),
        (
            "Ciclos",
            b.cycle_count.map(|c| c.to_string()).unwrap_or_else(inv),
            "cargas completas".into(),
        ),
        ("Potência", pot, pot_note),
        ("Tensão", tensao, "agora".into()),
    ];
    for (c, (label, valor, nota)) in cols.iter().zip(dados.iter()) {
        let base = pos2(c.x, inner.top() + 30.0);
        p.text(
            base,
            Align2::LEFT_TOP,
            *label,
            theme::font(13.0),
            theme::ROTULO,
        );
        p.text(
            base + vec2(0.0, 20.0),
            Align2::LEFT_TOP,
            valor,
            theme::bold(20.0),
            theme::TEXTO,
        );
        if !nota.is_empty() {
            p.text(
                base + vec2(0.0, 46.0),
                Align2::LEFT_TOP,
                nota,
                theme::font(12.0),
                theme::ROTULO,
            );
        }
    }
}

// ---------- confirmação ----------

/// Janela de confirmação da calibração — texto exato do DESIGN.
fn confirm_dialog(ctx: &egui::Context, st: &mut UiState, cmd: &CmdTx) {
    if !st.calib_confirm {
        return;
    }
    egui::Window::new("Calibrar bateria")
        .title_bar(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .frame(
            egui::Frame::new()
                .fill(theme::CARD)
                .stroke(Stroke::new(1.0, theme::DESTAQUE))
                .corner_radius(12.0)
                .inner_margin(20.0),
        )
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(
                egui::RichText::new(
                    "Calibrar a bateria? Ela vai carregar, descarregar por completo e carregar de novo. Leva horas, e o notebook precisa ficar na tomada.",
                )
                .font(theme::font(15.0))
                .color(theme::TEXTO),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                // Reserva o lugar de cada botão: sem isso os dois ficam um
                // sobre o outro.
                ui.spacing_mut().item_spacing.x = 10.0;
                let size = vec2(110.0, 32.0);
                let (ok_r, _) = ui.allocate_exact_size(size, Sense::hover());
                let (no_r, _) = ui.allocate_exact_size(size, Sense::hover());
                if widgets::button(
                    ui,
                    ok_r,
                    "Calibrar",
                    true,
                ) {
                    st.refused = None;
                    let _ = cmd.send(BusCmd::StartCalibration);
                    st.calib_confirm = false;
                }
                if widgets::button(
                    ui,
                    no_r,
                    "Cancelar",
                    true,
                ) {
                    st.calib_confirm = false;
                }
            });
        });
}
