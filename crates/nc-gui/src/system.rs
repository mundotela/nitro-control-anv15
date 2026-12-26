//! Tela Sistema (M4): "Perfil de energia" e "Estado do controle".
//! O cartão "Comportamento" do protótipo só entra na M6 (DESIGN) —
//! nada de botão que ainda não funciona.

use std::time::Instant;

use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use nc_core::ControlState;

use crate::bus::{BusCmd, CmdTx};
use crate::fmt;
use crate::layout;
use crate::state::UiState;
use crate::theme;
use crate::widgets;

/// Rótulos da tela ↔ nomes do `platform_profile` (tabela do ARQUITETURA).
const PROFILES: &[(&str, &str)] = &[
    ("Economia", "low-power"),
    ("Silencioso", "quiet"),
    ("Equilibrado", "balanced"),
    ("Desempenho", "balanced-performance"),
];

/// Nome do perfil na tela; perfil fora da tabela aparece como veio.
pub fn rotulo(id: &str) -> &str {
    PROFILES
        .iter()
        .find(|(_, p)| *p == id)
        .map_or(id, |(l, _)| *l)
}

fn stack(ui: &mut Ui, h: f32) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    ui.add_space(layout::GAP);
    r
}

pub fn draw(ui: &mut Ui, st: &mut UiState, cmd: &CmdTx) {
    let perfil = stack(ui, 148.0);
    let estado = stack(ui, 240.0);
    let comp = stack(ui, 240.0);
    perfil_card(ui, perfil, st, cmd);
    estado_card(ui, estado, st);
    comportamento_card(ui, comp, st, cmd);
}

/// Cartão "Comportamento" (M6): três opções que moram no serviço. O
/// interruptor só vira depois da confirmação — com pedido pendente,
/// o valor exibido continua o último confirmado pelo `GetOptions`.
fn comportamento_card(ui: &mut Ui, cell: Rect, st: &mut UiState, cmd: &CmdTx) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Comportamento",
        theme::bold(16.0),
        theme::TEXTO,
    );

    let up = st.service_up(Instant::now());
    let opt = st.options.clone();
    let ocupado = st.opt_pending.is_some();

    let pedir = |st: &mut UiState, cmd: &CmdTx, campo: &str, novo: bool| {
        if let Some(mut o) = st.options.clone() {
            match campo {
                "boot" => o.apply_preset_on_boot = novo,
                "tray" => o.show_in_tray = novo,
                _ => o.nitro_key = novo,
            }
            st.refused = None;
            st.opt_pending = Some(campo.to_string());
            let _ = cmd.send(BusCmd::SetOptions(o));
        }
    };

    let linhas: [(&str, &str, &str); 3] = [
        (
            "boot",
            "Aplicar o último preset ao ligar",
            "Se desligado, começa no Automático.",
        ),
        (
            "tray",
            "Mostrar na bandeja",
            "Trocar de preset sem abrir a janela.",
        ),
        (
            "key",
            "Abrir com a tecla Nitro",
            "Apertar de novo fecha a janela. Precisa da bandeja.",
        ),
    ];
    let top = inner.top() + 30.0;
    let row_h = (inner.bottom() - top) / 3.0;
    for (i, &(campo, titulo, desc0)) in linhas.iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(inner.left(), top + i as f32 * row_h),
            vec2(inner.width(), row_h),
        );
        let mut desc = desc0;
        let on = opt.as_ref().map(|o| match campo {
            "boot" => o.apply_preset_on_boot,
            "tray" => o.show_in_tray,
            _ => o.nitro_key,
        });
        // A tecla precisa da bandeja (ARQUITETURA): sem ela a opção
        // fica bloqueada e o motivo aparece escrito na descrição.
        let mut habilitado = up && !ocupado;
        if campo == "key" && opt.as_ref().is_some_and(|o| !o.show_in_tray) {
            habilitado = false;
            desc = "Precisa da bandeja: ligue «Mostrar na bandeja».";
        }
        if !up {
            desc = "Serviço parado.";
        }
        let ctrl = widgets::setting_row(ui, row, titulo, desc, 44.0);
        let tr = Rect::from_center_size(ctrl.center(), vec2(44.0, 24.0));
        if widgets::toggle(ui, tr, on, habilitado, campo) {
            pedir(st, cmd, campo, !on.unwrap_or(false));
        }
    }
}

fn perfil_card(ui: &mut Ui, cell: Rect, st: &mut UiState, cmd: &CmdTx) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Perfil de energia",
        theme::bold(16.0),
        theme::TEXTO,
    );
    p.text(
        pos2(inner.left(), inner.top() + 24.0),
        Align2::LEFT_TOP,
        "Os perfis disponíveis mudam entre tomada e bateria",
        theme::font(13.0),
        theme::ROTULO,
    );

    let up = st.service_up(Instant::now());
    let dev = st.devices.as_ref();
    let atual = dev.map(|d| d.profile.as_str()).filter(|s| !s.is_empty());
    let atual_label = atual.and_then(|n| PROFILES.iter().find(|(_, id)| *id == n).map(|(l, _)| *l));
    // Opção apagada = fora da lista permitida AGORA (DESIGN: "Disponível
    // na tomada"). Sem a lista, nada habilitado: não há o que pedir.
    let opts: Vec<(&str, bool)> = PROFILES
        .iter()
        .map(|(label, id)| {
            let ok = dev.is_some_and(|d| d.allowed_profiles.iter().any(|p| p == id));
            (*label, up && ok)
        })
        .collect();
    let row = Rect::from_min_size(
        pos2(inner.left(), inner.top() + 50.0),
        vec2(inner.width(), 32.0),
    );
    // O motivo fica escrito, não só ao passar o mouse.
    let na_bateria = dev.is_some_and(|d| d.power_source != "ac");
    let nota = match (dev, na_bateria, atual_label) {
        (Some(d), _, _) if d.allowed_profiles.is_empty() => "Não foi possível ler os perfis.",
        (Some(_), true, _) => "Silencioso e Desempenho: disponíveis na tomada.",
        (Some(_), _, None) => "Não foi possível ler o perfil atual.",
        _ => "O COSMIC também pode mudar este perfil.",
    };
    p.text(
        pos2(inner.left(), row.bottom() + 10.0),
        Align2::LEFT_TOP,
        nota,
        theme::font(13.0),
        theme::ROTULO,
    );
    if let Some(label) =
        widgets::segmented(ui, row, &opts, atual_label, "Disponível na tomada", false)
        && let Some((_, id)) = PROFILES.iter().find(|(l, _)| *l == label)
    {
        st.refused = None;
        let _ = cmd.send(BusCmd::SetPowerProfile((*id).into()));
    }
}

fn estado_card(ui: &mut Ui, cell: Rect, st: &UiState) {
    let p = ui.painter_at(cell);
    widgets::card(&p, cell);
    let inner = cell.shrink(layout::PAD);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Estado do controle",
        theme::bold(16.0),
        theme::TEXTO,
    );

    let up = st.service_up(Instant::now());
    let inv = || "Indisponível".to_string();
    let servico = if up {
        st.status
            .as_ref()
            .map(|s| format!("Ativo {}", s.app_version))
            .unwrap_or_else(|| "Ativo".into())
    } else if st.health_present() {
        "Sem resposta".to_string()
    } else {
        "Parado".to_string()
    };
    let driver = st
        .status
        .as_ref()
        .map(|s| {
            if s.driver_present {
                format!("Linuwu Sense carregado {}", s.driver_version)
            } else {
                "não encontrado".to_string()
            }
        })
        .unwrap_or_else(inv);
    let damx = match st.tele.as_ref().map(|t| t.control) {
        Some(ControlState::DamxActive) => "Ligado",
        Some(_) if up => "Desligado",
        _ => "Indisponível",
    };
    let protecao = fmt::temp(nc_core::fans::PROTECT_CPU_MC);
    let linhas: [(String, String); 8] = [
        ("Serviço".into(), servico),
        ("Driver".into(), driver),
        ("Serviço do DAMX".into(), damx.to_string()),
        ("Proteção de temperatura".into(), protecao),
        (
            "Notebook".into(),
            st.local.product_name.clone().unwrap_or_else(inv),
        ),
        (
            "BIOS".into(),
            st.local.bios_version.clone().unwrap_or_else(inv),
        ),
        (
            "Sistema".into(),
            st.local.os_name.clone().unwrap_or_else(inv),
        ),
        (
            "Kernel".into(),
            st.local.kernel_release.clone().unwrap_or_else(inv),
        ),
    ];

    let top = inner.top() + 26.0;
    let row_h = (inner.bottom() - top) / linhas.len() as f32;
    for (i, (label, value)) in linhas.iter().enumerate() {
        let y = top + i as f32 * row_h + (row_h - 18.0) / 2.0;
        let resp = ui.interact(
            Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), row_h.min(22.0))),
            ui.scope_id().with("est").with(label.as_str()),
            Sense::hover(),
        );
        let vfont = theme::font(14.0);
        let vcolor = if *label == "Driver" && value.starts_with("Linuwu") {
            theme::OK
        } else {
            theme::TEXTO
        };
        let (vgal, vcut) = widgets::ellipsize(&p, value, &vfont, vcolor, inner.width() * 0.62);
        let vw = vgal.size().x;
        p.galley(pos2(inner.right() - vw, y), vgal, vcolor);
        if vcut {
            resp.clone().on_hover_text(value);
        }
        let (lgal, lcut) = widgets::ellipsize(
            &p,
            label,
            &theme::font(14.0),
            theme::ROTULO,
            inner.width() - vw - 16.0,
        );
        p.galley(pos2(inner.left(), y), lgal, theme::ROTULO);
        if lcut {
            resp.clone().on_hover_text(label);
        }
    }
}
