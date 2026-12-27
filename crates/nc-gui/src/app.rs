//! Janela: menu lateral com as oito telas, conteúdo e faixas de aviso.

use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{
    Align, Align2, Color32, Context, Frame, Layout, Rect, Stroke, StrokeKind, Ui, UiBuilder, pos2,
    vec2,
};

use nc_core::{
    ControlState, DAMX_BLOCK_MSG, VALID_CPU_FAN, VALID_CPU_TEMP, VALID_GPU_FAN, VALID_GPU_TEMP,
};

use crate::battery;
use crate::bus::{self, BusCmd, BusEvent, CmdTx};
use crate::cpu;
use crate::fans;
use crate::gpu;
use crate::keyboard;
use crate::local::{self, WorkerCtl};
use crate::memdisk;
use crate::nvml;
use crate::overview;
use crate::state::{Local, Nvidia, SCREENS, Screen, UiState};
use crate::system;
use crate::theme;
use crate::widgets;
use crate::windowctl::WinEvt;

const MENU_W: f32 = 228.0;

pub struct NitroControlApp {
    st: UiState,
    rx: Receiver<BusEvent>,
    local_rx: Receiver<Local>,
    nvidia_rx: Receiver<Nvidia>,
    /// Tela atual + visibilidade para os leitores em segundo plano.
    ctl: std::sync::Arc<WorkerCtl>,
    retry_tx: Sender<()>,
    cmd_tx: CmdTx,
    last_frame: std::time::Instant,
    started: std::time::Instant,
    minimize_after: Option<u64>,
    printed_size: Option<(f32, f32)>,
    test_cmd: Option<BusCmd>,
    /// Pedidos `Close`/`Show` da bandeja (janela única — M6). `None`
    /// quando não há barramento de sessão.
    win_rx: Option<Receiver<WinEvt>>,
}

impl NitroControlApp {
    pub fn new(win_rx: Option<Receiver<WinEvt>>) -> Self {
        let (tx, rx) = channel();
        let (retry_tx, retry_rx) = channel();
        let cmd_tx = bus::spawn(tx, retry_rx);
        let ctl = local::WorkerCtl::new();
        let (ltx, lrx) = channel();
        local::spawn(ltx, ctl.clone());
        let (ntx, nrx) = channel();
        nvml::spawn(ntx, ctl.clone());
        let mut st = UiState::default();
        // Apoio a captura: NC_GUI_SCREEN=ventoinhas abre direto numa tela.
        if let Ok(s) = std::env::var("NC_GUI_SCREEN") {
            st.screen = SCREENS
                .iter()
                .find(|(_, l)| l.eq_ignore_ascii_case(&s))
                .map(|(s, _)| *s)
                .unwrap_or_default();
        }
        Self {
            st,
            rx,
            local_rx: lrx,
            nvidia_rx: nrx,
            ctl,
            retry_tx,
            cmd_tx,
            last_frame: std::time::Instant::now(),
            started: std::time::Instant::now(),
            printed_size: None,
            minimize_after: std::env::var("NC_GUI_MINIMIZE_AFTER")
                .ok()
                .and_then(|s| s.parse().ok()),
            win_rx,
            test_cmd: std::env::var("NC_GUI_CMD").ok().and_then(|s| {
                Some(match s.as_str() {
                    "limit" => BusCmd::SetBatteryLimit(true),
                    "kbd" => BusCmd::SetKeyboardTimeout(true),
                    "cal" => BusCmd::StartCalibration,
                    "stop" => BusCmd::StopCalibration,
                    s if s.starts_with("usb:") => BusCmd::SetUsbCharging(s[4..].parse().ok()?),
                    s if s.starts_with("profile:") => BusCmd::SetPowerProfile(s[8..].to_string()),
                    _ => return None,
                })
            }),
        }
    }

    fn drain(&mut self) {
        let now = std::time::Instant::now();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BusEvent::Status(s) => {
                    self.st.health.on_data(now);
                    // O preset só aparece como ativo depois da
                    // confirmação do serviço.
                    if self
                        .st
                        .pending
                        .as_deref()
                        .is_some_and(|p| s.preset.eq_ignore_ascii_case(p))
                    {
                        self.st.pending = None;
                    }
                    self.st.status = Some(*s);
                }
                BusEvent::Telemetry(t) => {
                    self.st.health.on_data(now);
                    self.st.tele = Some(t);
                }
                BusEvent::Presets(p) => self.st.presets = p,
                BusEvent::Devices(d) => {
                    self.st.health.on_data(now);
                    self.st.devices = Some(*d);
                    // Apoio a captura: NC_GUI_CMD=limit|usb:N|kbd|profile:NOME|cal
                    // dispara o pedido assim que os dispositivos chegam.
                    if let Some(c) = self.test_cmd.take() {
                        let _ = self.cmd_tx.send(c);
                    }
                }
                BusEvent::FanConfig(c) => {
                    self.st.fan_cfg = Some(*c);
                    // Em arrasto, a atualização do serviço não pode
                    // jogar fora o ponto que o usuário segura.
                    if !self.st.dragging {
                        self.st.draft = None;
                    }
                }
                BusEvent::CmdDone { what, err } => {
                    if let Some(e) = err {
                        self.st.refused = Some(format!("{what}: {e}"));
                        self.st.pending = None;
                        self.st.opt_pending = None;
                        // Recusado: a tela volta ao que está aplicado —
                        // o rascunho recusado não fica parado na tela.
                        self.st.draft = None;
                    }
                    // Sem erro: a confirmação de preset chega pelo
                    // próximo Status; o pendente continua até lá.
                }
                BusEvent::Options(o) => {
                    let was_tray = self.st.options.as_ref().map(|o| o.show_in_tray);
                    self.st.options = Some(o.clone());
                    self.st.opt_pending = None;
                    // Mudou e foi confirmada pelo serviço: agora o lado
                    // da sessão — cópia Hidden ou subir a bandeja. A
                    // primeira leitura não é mudança: não grava nada.
                    match was_tray {
                        None => crate::autostart::ao_abrir(o.show_in_tray),
                        Some(antes) if antes != o.show_in_tray => {
                            crate::autostart::aplicar(o.show_in_tray);
                        }
                        Some(_) => {}
                    }
                }
                BusEvent::Down => self.st.health.on_down(),
            }
        }
        while let Ok(l) = self.local_rx.try_recv() {
            self.st.set_local(l);
        }
        // A NVIDIA vem da thread própria, em outro ritmo.
        while let Ok(n) = self.nvidia_rx.try_recv() {
            self.st.local.nvidia = n;
        }
    }
}

impl eframe::App for NitroControlApp {
    // Lógica sem desenho: também roda com a janela escondida, então a
    // telemetria e o histórico seguem entrando.
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        // Apoio ao teste de CPU minimizada: NC_GUI_MINIMIZE_AFTER=5
        // manda a janela se minimizar de verdade após N segundos.
        if let Some(s) = self.minimize_after
            && self.started.elapsed() > std::time::Duration::from_secs(s)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            self.minimize_after = None;
        }
        self.drain();

        // Pedidos da bandeja (janela única — M6): Close fecha; Show
        // tira da minimização e pede foco — se o COSMIC negar o foco,
        // não se insiste nem se abre outra.
        if let Some(rx) = &self.win_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    WinEvt::Close => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    WinEvt::Show => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
            }
        }

        let now = std::time::Instant::now();
        let up = self.st.service_up(now);

        // Um ponto de histórico por segundo, com ou sem serviço: com o
        // serviço fora o tempo avança e o gráfico deixa um vazio.
        if self
            .st
            .last_hist_push
            .is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_secs(1))
        {
            let t = if up { self.st.tele.clone() } else { None };
            self.st.push_history(t.as_ref(), now);
        }

        let dt = self.last_frame.elapsed().as_secs_f32();
        self.last_frame = now;

        // Animação dos ponteiros (~0,7 s de transição, design). Com o
        // serviço vencido os alvos viram None — os ponteiros saem.
        let t = self.st.tele.as_ref().filter(|_| up);
        UiState::animate(
            &mut self.st.shown.cpu_temp,
            t.and_then(|t| (t.valid_mask & VALID_CPU_TEMP != 0).then_some(t.cpu_temp_mc as f32)),
            dt,
        );
        UiState::animate(
            &mut self.st.shown.gpu_temp,
            t.and_then(|t| (t.valid_mask & VALID_GPU_TEMP != 0).then_some(t.gpu_temp_mc as f32)),
            dt,
        );
        UiState::animate(
            &mut self.st.shown.cpu_fan,
            t.and_then(|t| (t.valid_mask & VALID_CPU_FAN != 0).then_some(t.cpu_fan_rpm as f32)),
            dt,
        );
        UiState::animate(
            &mut self.st.shown.gpu_fan,
            t.and_then(|t| (t.valid_mask & VALID_GPU_FAN != 0).then_some(t.gpu_fan_rpm as f32)),
            dt,
        );
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // Leitores em segundo plano precisam saber a tela atual e se a
        // janela está visível (a NVML só abre nas telas certas com a
        // janela desenhada). Minimizada → `hide()` fecha na hora.
        self.ctl.set_screen(self.st.screen);
        if ui.ctx().input(|i| i.viewport().minimized).unwrap_or(false) {
            self.ctl.hide();
        } else {
            self.ctl.mark_frame();
        }

        let full = ui.max_rect();
        // Apoio a teste: NC_GUI_PRINT_SIZE=1 imprime o tamanho real da
        // janela sempre que muda (o tiling pode ignorar o tamanho pedido).
        if std::env::var_os("NC_GUI_PRINT_SIZE").is_some()
            && self.printed_size != Some((full.width(), full.height()))
        {
            println!("NC_SIZE={:.0}x{:.0}", full.width(), full.height());
            self.printed_size = Some((full.width(), full.height()));
        }

        // Menu lateral fixo de 228 px.
        let menu_rect = Rect::from_min_max(full.min, pos2(full.left() + MENU_W, full.bottom()));
        ui.painter().rect_filled(menu_rect, 0, theme::LATERAL);
        let mut menu_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(menu_rect.shrink2(vec2(10.0, 16.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        sidebar(&mut menu_ui, &mut self.st, std::time::Instant::now());

        // Conteúdo.
        let content = Rect::from_min_max(pos2(full.left() + MENU_W, full.top()), full.max);
        ui.painter().rect_filled(content, 0, theme::FUNDO);
        let mut cui = ui.new_child(
            UiBuilder::new()
                .max_rect(content.shrink2(vec2(20.0, 10.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        let now = std::time::Instant::now();
        header(&mut cui, &self.st);
        banners(&mut cui, &self.st, now, &self.retry_tx);
        // Na altura mínima o conteúdo rola em vez de cortar.
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut cui, |ui| match self.st.screen {
                Screen::Overview => overview::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::Fans => fans::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::Cpu => cpu::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::Gpu => gpu::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::MemDisk => memdisk::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::Battery => battery::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::Keyboard => keyboard::draw(ui, &mut self.st, &self.cmd_tx),
                Screen::System => system::draw(ui, &mut self.st, &self.cmd_tx),
            });

        // Repintura a 4 Hz: telemetria chega a 1 Hz e a animação dos
        // ponteiros pede quadros extras. Com a janela escondida, só o
        // `logic` roda — nada é desenhado.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
}

fn sidebar(ui: &mut Ui, st: &mut UiState, now: std::time::Instant) {
    // Logotipo.
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::hover());
        widgets::icon(&ui.painter_at(r), Screen::Fans, r, theme::DESTAQUE);
        ui.label(
            egui::RichText::new("Nitro Control")
                .font(theme::bold(17.0))
                .color(theme::TEXTO),
        );
    });
    ui.add_space(20.0);

    for (screen, label) in SCREENS {
        menu_item(ui, *screen, label, st);
    }

    // Situação do serviço no rodapé.
    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            let up = st.service_up(now);
            ui.painter_at(r).circle_filled(
                r.center(),
                4.0,
                if up { theme::OK } else { theme::CRITICO },
            );
            ui.label(
                egui::RichText::new(if up {
                    "Serviço ativo"
                } else {
                    "Serviço parado"
                })
                .font(theme::font(13.0))
                .color(if up { theme::OK } else { theme::CRITICO }),
            );
        });
    });
}

fn menu_item(ui: &mut Ui, screen: Screen, label: &str, st: &mut UiState) {
    let h = 40.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::click());
    let selected = st.screen == screen;
    let hovered = resp.hovered();
    let p = ui.painter_at(rect);

    let bg = if selected {
        theme::CARD2
    } else if hovered {
        theme::CARD
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect.shrink(2.0), 8.0, bg);
    }
    if selected {
        p.rect_filled(
            Rect::from_min_size(rect.min + vec2(2.0, 8.0), vec2(3.0, h - 16.0)),
            1.5,
            theme::DESTAQUE,
        );
    }

    let fg = if selected {
        theme::DESTAQUE
    } else if hovered {
        theme::TEXTO
    } else {
        theme::TEXTO2
    };
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 30.0, rect.center().y), vec2(17.0, 17.0));
    widgets::icon(&p, screen, icon_rect, fg);
    p.text(
        pos2(rect.left() + 52.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(15.0),
        fg,
    );
    if resp.clicked() {
        st.screen = screen;
    }
}

fn header(ui: &mut Ui, st: &UiState) {
    let title = SCREENS
        .iter()
        .find(|(s, _)| *s == st.screen)
        .map(|(_, n)| *n)
        .unwrap_or("");
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .font(theme::bold(24.0))
                .color(theme::DESTAQUE),
        );
        // Chip de preset só aparece quando um preset estiver ativo de
        // verdade (confirmado pelo serviço).
        if let Some(status) = &st.status
            && status.preset != "none"
        {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                preset_chip(ui, &status.preset);
                if status.protection_active {
                    // Regra 3: texto discreto, sem alarme — vermelho só
                    // quando o resfriamento falha (faixa acima).
                    let temp = st
                        .tele
                        .as_ref()
                        .filter(|t| t.valid_mask & VALID_CPU_TEMP != 0)
                        .map(|t| format!(" a {} °C", t.cpu_temp_mc / 1000))
                        .unwrap_or_default();
                    ui.label(
                        egui::RichText::new(format!("Resfriamento máximo{temp}"))
                            .font(theme::font(13.0))
                            .color(theme::AVISO),
                    );
                }
            });
        }
    });
    ui.add_space(4.0);
}

fn preset_chip(ui: &mut Ui, preset: &str) {
    let text = format!("Preset {preset}");
    let gal = ui
        .painter()
        .layout_no_wrap(text.clone(), theme::font(14.0), theme::TEXTO);
    let w = gal.size().x + 24.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 26.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect(
        rect,
        13.0,
        theme::CARD2,
        Stroke::new(1.0, theme::DESTAQUE),
        StrokeKind::Outside,
    );
    p.text(
        pos2(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::font(14.0),
        theme::TEXTO,
    );
}

fn banners(ui: &mut Ui, st: &UiState, now: std::time::Instant, retry_tx: &Sender<()>) {
    // Sem driver, toda gravação falha e o aviso certo é o do driver, logo
    // abaixo: mandar desligar o notebook assustaria à toa.
    if st.service_up(now)
        && st.status.as_ref().is_none_or(|s| s.driver_present)
        && st
            .tele
            .as_ref()
            .is_some_and(|t| t.control == ControlState::CoolingFailed)
    {
        // Falha de resfriamento (regra 3): único caso de faixa vermelha.
        banner_colored(
            ui,
            "A ventoinha não acelerou como pedido. Feche o que estiver pesado e, se continuar quente, desligue o notebook.",
            None,
            theme::CRITICO,
        );
        ui.add_space(8.0);
    }
    if !st.service_up(now) {
        // Presente mas vencido = serviço travado; ausente = parado.
        let msg = if st.status.is_some() && st.health_present() {
            "O serviço parou de responder. As ventoinhas estão no automático."
        } else {
            "Serviço parado. As ventoinhas estão no automático."
        };
        banner(ui, msg, Some(retry_tx));
        ui.add_space(8.0);
        return;
    }
    if let Some(s) = &st.status
        && !s.driver_present
    {
        banner(
            ui,
            "Driver linuwu_sense não encontrado. Sem ele, o app só mostra leituras. Para instalar, siga docs/DRIVER.md em github.com/mundotela/nitro-control-anv15. Se já funcionava, ele pode ter sumido ao atualizar o kernel: veja o MANUAL.",
            None,
        );
        ui.add_space(8.0);
    }
    if st.service_up(now)
        && st
            .tele
            .as_ref()
            .is_some_and(|t| t.control == ControlState::SensorInvalid)
    {
        // Regra 4: a janela mostra o motivo.
        banner(
            ui,
            "Sem leitura válida de temperatura. Se continuar, as ventoinhas voltam ao automático.",
            None,
        );
        ui.add_space(8.0);
    }
    if st.service_up(now)
        && st
            .tele
            .as_ref()
            .is_some_and(|t| t.control == ControlState::DamxActive)
    {
        // Regra 8: o DAMX está no comando — texto do DESIGN.md.
        banner(ui, DAMX_BLOCK_MSG, None);
        ui.add_space(8.0);
    }
    if let Some(r) = &st.refused {
        banner_colored(ui, &format!("Pedido recusado: {r}"), None, theme::AVISO);
        ui.add_space(8.0);
    }
}

fn banner(ui: &mut Ui, msg: &str, retry: Option<&Sender<()>>) {
    banner_colored(ui, msg, retry, theme::AVISO)
}

fn banner_colored(ui: &mut Ui, msg: &str, retry: Option<&Sender<()>>, stroke: Color32) {
    Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Sem botão, o texto quebra na largura da tela. Dentro de um
            // `horizontal` ele não quebra e alarga a janela inteira.
            if retry.is_none() {
                ui.label(
                    egui::RichText::new(msg)
                        .font(theme::font(15.0))
                        .color(theme::TEXTO),
                );
                return;
            }
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(msg)
                        .font(theme::font(15.0))
                        .color(theme::TEXTO),
                );
                if let Some(tx) = retry {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Tentar de novo").color(theme::TEXTO),
                            ))
                            .clicked()
                        {
                            let _ = tx.send(());
                        }
                    });
                }
            });
        });
}

pub fn run(win_rx: Option<Receiver<WinEvt>>) -> eframe::Result<()> {
    let size = std::env::var("NC_GUI_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse().ok()?, h.parse().ok()?])
        })
        .unwrap_or([1180.0, 760.0]);
    let pos = std::env::var("NC_GUI_POS").ok().and_then(|s| {
        let (x, y) = s.split_once(',')?;
        Some([x.parse().ok()?, y.parse().ok()?])
    });
    let min_size = std::env::var("NC_GUI_MIN")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some([w.parse().ok()?, h.parse().ok()?])
        })
        .unwrap_or([1000.0, 650.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Nitro Control")
        .with_inner_size(size)
        .with_min_inner_size(min_size)
        .with_fullscreen(std::env::var_os("NC_GUI_FULLSCREEN").is_some());
    if let Some(p) = pos {
        viewport = viewport.with_position(p);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "nitro-control",
        options,
        Box::new(|cc| {
            // NC_GUI_ZOOM=1.25 simula a escala do COSMIC nos testes.
            if let Some(z) = std::env::var("NC_GUI_ZOOM")
                .ok()
                .and_then(|s| s.parse::<f32>().ok())
            {
                cc.egui_ctx.set_zoom_factor(z);
            }
            theme::install(&cc.egui_ctx);
            Ok(Box::new(NitroControlApp::new(win_rx)))
        }),
    )
}
