#![forbid(unsafe_code)]

//! `nitro-control-agent` — bandeja do Nitro Control (M6).
//!
//! Um processo por sessão, no nome `org.nitrocontrol.Agent1` do
//! D-Bus do usuário — a segunda instância sai sem erro. O menu é:
//! "CPU X °C, GPU Y °C", os presets com o ativo marcado e
//! "Abrir Nitro Control". O serviço (no barramento do sistema, ou da
//! sessão com `--session-bus`) é a única fonte: nada de NVML, `/proc`
//! ou `$NS` aqui.
//!
//! - O preset só aparece marcado depois que o serviço confirma —
//!   pedido recusado não muda a marca.
//! - Serviço parado: "Serviço parado" na primeira linha e presets
//!   desativados; a bandeja volta sozinha quando ele volta.
//! - A tecla Nitro chega pelo sinal `NitroKeyPressed`: janela aberta
//!   (nome `org.nitrocontrol.Window1` com dono) → `Close`; sem janela
//!   → abre o `nitro-control`. Sem a bandeja, a tecla não faz nada.
//! - Sem área de ícones no painel, a bandeja espera e tenta de novo;
//!   a tecla funciona mesmo assim — o D-Bus não depende do painel.
//! - Opção "Mostrar na bandeja" desligada: grava a cópia com
//!   `Hidden=true` em `~/.config/autostart/` e encerra.
//! - A janela aberta daqui é processo independente (`setsid -f`):
//!   se a bandeja cair a janela continua, e nada vira zumbi.

use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_lite::StreamExt;
use ksni::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use nc_core::fans::PresetInfo;
use nc_core::{
    AGENT_BUS_NAME, BUS_NAME, BehaviorOptions, OBJECT_PATH, Telemetry, WINDOW_BUS_NAME, WINDOW_PATH,
};
use tokio::sync::mpsc::UnboundedSender;

/// Intervalo de nova tentativa quando não há área de ícones no painel.
const RETRY_SNI: Duration = Duration::from_secs(5);

/// Pedidos vindos dos itens do menu (o `activate` do ksni é síncrono —
/// o trabalho assíncrono acontece no laço principal).
enum TrayCmd {
    SetPreset(String),
    OpenWindow,
}

/// Estado do que a bandeja mostra — atualizado pelo laço e lido pelo
/// `menu()` do ksni a cada abertura.
#[derive(Default)]
struct Model {
    cpu_c: Option<i64>,
    gpu_c: Option<i64>,
    presets: Vec<PresetInfo>,
    /// Nome do preset ativo (vem do `GetStatus` — é o confirmado).
    active: String,
    service_up: bool,
}

impl Model {
    fn top_line(&self) -> String {
        if !self.service_up {
            return "Serviço parado".into();
        }
        let cpu = self
            .cpu_c
            .map(|c| format!("{c} °C"))
            .unwrap_or_else(|| "—".into());
        let gpu = self
            .gpu_c
            .map(|c| format!("{c} °C"))
            .unwrap_or_else(|| "—".into());
        format!("CPU {cpu}, GPU {gpu}")
    }

    /// O que o menu mostra hoje — comparado para reenviar só quando
    /// muda o que se vê (regra: nada de `update` a cada segundo).
    fn snapshot(&self) -> String {
        let presets: String = self
            .presets
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{}|{}|{}|{}",
            self.top_line(),
            presets,
            self.active,
            self.service_up
        )
    }
}

struct NitroTray {
    model: Arc<Mutex<Model>>,
    tx: UnboundedSender<TrayCmd>,
}

impl ksni::Tray for NitroTray {
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "nitro-control".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn title(&self) -> String {
        "Nitro Control".into()
    }

    fn icon_name(&self) -> String {
        // Vazio de propósito: com um nome, o painel do COSMIC procura
        // no tema e, se não achar, mostra um ícone genérico — só usa o
        // pixmap abaixo quando não há nome nenhum.
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        icon_fan()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: String::new(),
            icon_pixmap: icon_fan(),
            title: "Nitro Control".into(),
            description: self.model.lock().map(|m| m.top_line()).unwrap_or_default(),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        // Clique esquerdo abre a janela (ou foca a já aberta).
        let _ = self.tx.send(TrayCmd::OpenWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let m = self
            .model
            .lock()
            .map(|m| m.clone_model())
            .unwrap_or_default();
        let mut items: Vec<MenuItem<Self>> = Vec::new();

        items.push(
            StandardItem {
                label: m.top_line(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);

        for p in &m.presets {
            let id = p.id.clone();
            let tx = self.tx.clone();
            let checked = m.service_up && (p.name == m.active || p.id == m.active);
            items.push(
                ksni::menu::CheckmarkItem {
                    label: p.name.clone(),
                    enabled: m.service_up,
                    checked,
                    activate: Box::new(move |_, _| {
                        let _ = tx.send(TrayCmd::SetPreset(id.clone()));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);
        {
            let tx = self.tx.clone();
            items.push(
                StandardItem {
                    label: "Abrir Nitro Control".into(),
                    enabled: true,
                    activate: Box::new(move |_, _| {
                        let _ = tx.send(TrayCmd::OpenWindow);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
    }
}

impl Model {
    fn clone_model(&self) -> Model {
        Model {
            cpu_c: self.cpu_c,
            gpu_c: self.gpu_c,
            presets: self.presets.clone(),
            active: self.active.clone(),
            service_up: self.service_up,
        }
    }
}

/// Lado do ícone enviado ao painel, que reduz para o tamanho dele.
const ICONE_LADO: i32 = 64;

/// Ícone da bandeja: a ventoinha de três pás do app em uma cor só, com
/// contraste em painel claro e escuro. ARGB32, fundo transparente.
///
/// Desenhado uma vez só: o ksni pede o ícone a cada mudança do texto do
/// menu, e refazer as contas a cada segundo custava 1% de um núcleo.
fn icon_fan() -> Vec<ksni::Icon> {
    static ICONE: OnceLock<Vec<ksni::Icon>> = OnceLock::new();
    ICONE.get_or_init(desenha_icone).clone()
}

fn desenha_icone() -> Vec<ksni::Icon> {
    // Amostras por lado de cada pixel: suaviza a borda.
    const SUB: i32 = 4;
    let (r, g, b) = (0x39u8, 0x87u8, 0xE5u8);
    let pas = pas_da_ventoinha();
    let mut data = Vec::with_capacity((ICONE_LADO * ICONE_LADO * 4) as usize);
    for y in 0..ICONE_LADO {
        for x in 0..ICONE_LADO {
            let mut dentro = 0;
            for k in 0..SUB * SUB {
                // Coordenadas do desenho: quadro de 24, como o SVG.
                let em = |p: i32, s: i32| {
                    (p as f32 + (s as f32 + 0.5) / SUB as f32) * 24.0 / ICONE_LADO as f32
                };
                let (px, py) = (em(x, k % SUB), em(y, k / SUB));
                let eixo = (px - 12.0).hypot(py - 12.0) <= 2.1;
                if eixo || pas.iter().any(|pa| no_poligono(pa, px, py)) {
                    dentro += 1;
                }
            }
            let alfa = (dentro * 255 / (SUB * SUB)) as u8;
            data.extend_from_slice(&[alfa, r, g, b]);
        }
    }
    vec![ksni::Icon {
        width: ICONE_LADO,
        height: ICONE_LADO,
        data,
    }]
}

/// As três pás como polígonos — a mesma curva do `nitro-control.svg`:
/// `M12 10.5 C9 8 9 3 13 2 C17 2 17 7 13 10.5 z`, a cada 120°.
fn pas_da_ventoinha() -> Vec<Vec<(f32, f32)>> {
    let bezier = |p: [(f32, f32); 4], t: f32| {
        let u = 1.0 - t;
        let c = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        p.iter()
            .zip(c)
            .fold((0.0, 0.0), |a, (q, k)| (a.0 + q.0 * k, a.1 + q.1 * k))
    };
    let mut pa = Vec::new();
    for curva in [
        [(12.0, 10.5), (9.0, 8.0), (9.0, 3.0), (13.0, 2.0)],
        [(13.0, 2.0), (17.0, 2.0), (17.0, 7.0), (13.0, 10.5)],
    ] {
        pa.extend((0..=12).map(|i| bezier(curva, i as f32 / 12.0)));
    }
    [0.0f32, 120.0, 240.0]
        .iter()
        .map(|g| {
            let (sen, cos) = g.to_radians().sin_cos();
            pa.iter()
                .map(|(x, y)| {
                    let (dx, dy) = (x - 12.0, y - 12.0);
                    (12.0 + dx * cos - dy * sen, 12.0 + dx * sen + dy * cos)
                })
                .collect()
        })
        .collect()
}

/// Ponto dentro do polígono (regra par-ímpar).
fn no_poligono(pol: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut dentro = false;
    let mut ant = pol[pol.len() - 1];
    for &p in pol {
        if (p.1 > y) != (ant.1 > y) && x < (ant.0 - p.0) * (y - p.1) / (ant.1 - p.1) + p.0 {
            dentro = !dentro;
        }
        ant = p;
    }
    dentro
}

/// Configuração do teste/desenvolvimento: barramento do serviço e
/// pastas de autostart falsas.
struct Args {
    /// `--session-bus`: o serviço de desenvolvimento mora no
    /// barramento da sessão (hardware falso), não no do sistema.
    session_bus: bool,
    /// `--autostart-src CAMINHO`: a fonte instalada em
    /// `/etc/xdg/autostart` (falsa nos testes).
    autostart_src: Option<std::path::PathBuf>,
    /// `--autostart-dir CAMINHO`: o `~/.config/autostart` (falso nos
    /// testes — nada real é gravado).
    autostart_dir: Option<std::path::PathBuf>,
    /// `--gui-bin CAMINHO`: binário aberto pela tecla/menu (teste).
    gui_bin: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        session_bus: false,
        autostart_src: None,
        autostart_dir: None,
        gui_bin: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--session-bus" => a.session_bus = true,
            "--autostart-src" => {
                a.autostart_src = Some(it.next().ok_or("--autostart-src pede um caminho")?.into())
            }
            "--autostart-dir" => {
                a.autostart_dir = Some(it.next().ok_or("--autostart-dir pede um caminho")?.into())
            }
            "--gui-bin" => a.gui_bin = Some(it.next().ok_or("--gui-bin pede um caminho")?),
            "--help" | "-h" => {
                println!(
                    "nitro-control-agent [--session-bus] [--autostart-src CAMINHO] [--autostart-dir CAMINHO] [--gui-bin CAMINHO]"
                );
                std::process::exit(0);
            }
            outro => return Err(format!("argumento desconhecido: {outro}")),
        }
    }
    Ok(a)
}

/// Onde moram os arquivos de autostart reais.
fn autostart_dirs(args: &Args) -> (std::path::PathBuf, std::path::PathBuf) {
    let src = args
        .autostart_src
        .clone()
        .unwrap_or_else(|| "/etc/xdg/autostart/nitro-control-agent.desktop".into());
    let dir = args.autostart_dir.clone().unwrap_or_else(|| {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME").unwrap_or_default();
                std::path::PathBuf::from(home).join(".config")
            })
            .join("autostart")
    });
    (src, dir)
}

/// Opção "Mostrar na bandeja" desligada: grava a cópia com
/// `Hidden=true` (da fonte instalada, com a nossa marca) e retorna
/// se a bandeja deve encerrar.
fn desligar_autostart(src: &std::path::Path, dir: &std::path::Path) {
    let Ok(orig) = std::fs::read_to_string(src) else {
        return;
    };
    let copia = dir.join(nc_core::AGENT_AUTOSTART_FILE);
    if !nc_core::autostart_pode_gravar(&std::fs::read_to_string(&copia)) {
        eprintln!(
            "nitro-control-agent: {} não é nosso; deixei como está",
            copia.display()
        );
        return;
    }
    let conteudo = nc_core::autostart_hidden_copy(&orig);
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&copia, conteudo);
}

/// Abre a janela como processo independente (`setsid -f`): se a
/// bandeja cair, a janela continua; o filho curto é esperado para
/// não virar zumbi.
fn abrir_janela(gui_bin: &str) {
    let bin = if std::path::Path::new(gui_bin).is_absolute() || gui_bin.contains('/') {
        gui_bin.to_string()
    } else {
        // Mesmo diretório do agente; senão, o PATH resolve.
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("nitro-control")))
            .filter(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| gui_bin.to_string())
    };
    match std::process::Command::new("setsid")
        .args(["-f", &bin])
        .spawn()
    {
        Ok(mut filho) => {
            // `setsid -f` sai na hora: o wait curto recolhe o filho —
            // a janela (neto) fica com o init. Sem zumbi.
            std::thread::spawn(move || {
                let _ = filho.wait();
            });
        }
        Err(e) => eprintln!("nitro-control-agent: não consegui abrir a janela: {e}"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nitro-control-agent: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;

    // Barramento da sessão: nome próprio (uma bandeja por sessão) e
    // ponte para a janela. Sem o nome, a segunda instância sai sem
    // erro — pela regra "uma só por sessão".
    let session = zbus::Connection::session()
        .await
        .map_err(|e| format!("barramento da sessão: {e}"))?;
    {
        let fdo = zbus::fdo::DBusProxy::new(&session)
            .await
            .map_err(|e| format!("proxy do barramento: {e}"))?;
        let nome = AGENT_BUS_NAME
            .try_into()
            .map_err(|e| format!("nome inválido: {e:?}"))?;
        match fdo
            .request_name(nome, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE)
            .await
        {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {}
            Ok(_) => {
                println!("nitro-control-agent: já existe uma bandeja nesta sessão; saindo");
                return Ok(());
            }
            Err(e) => return Err(format!("nome {AGENT_BUS_NAME}: {e}")),
        }
    }

    // Barramento do serviço: sistema em produção, sessão em teste.
    let daemon_conn = if args.session_bus {
        session.clone()
    } else {
        zbus::Connection::system()
            .await
            .map_err(|e| format!("barramento do sistema: {e}"))?
    };
    let proxy = zbus::Proxy::new(
        &daemon_conn,
        BUS_NAME,
        OBJECT_PATH,
        "org.nitrocontrol.Daemon1",
    )
    .await
    .map_err(|e| format!("proxy do serviço: {e}"))?;

    // Desligada, sai antes de mostrar o ícone.
    let (auto_src, auto_dir) = autostart_dirs(&args);
    if opcao_desligada(&proxy, &auto_src, &auto_dir).await {
        return Ok(());
    }

    let model = Arc::new(Mutex::new(Model::default()));
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<TrayCmd>();

    // A bandeja tenta subir e retenta quando não há painel: o D-Bus
    // (e a tecla Nitro) seguem vivos mesmo sem ícone.
    let tray_model = model.clone();
    let (sn_tx, mut sn_rx) = tokio::sync::mpsc::unbounded_channel::<ksni::Handle<NitroTray>>();
    std::thread::spawn({
        let tx = cmd_tx.clone();
        move || loop_sni(tray_model, tx, sn_tx)
    });

    let mut tele = proxy
        .receive_signal("Telemetry")
        .await
        .map_err(|e| format!("assinatura de Telemetry: {e}"))?;
    let mut changed = proxy
        .receive_signal("StateChanged")
        .await
        .map_err(|e| format!("assinatura de StateChanged: {e}"))?;
    let mut key = proxy
        .receive_signal("NitroKeyPressed")
        .await
        .map_err(|e| format!("assinatura de NitroKeyPressed: {e}"))?;
    let mut owner = proxy
        .receive_owner_changed()
        .await
        .map_err(|e| format!("assinatura de dono: {e}"))?;

    // Estado inicial, lido já com as assinaturas de pé: uma mudança
    // entre a leitura e a assinatura não se perde.
    refresh(&proxy, &model).await;

    let mut last_snap = String::new();
    let mut tray: Option<ksni::Handle<NitroTray>> = None;
    let gui_bin = args
        .gui_bin
        .clone()
        .unwrap_or_else(|| "nitro-control".into());

    loop {
        tokio::select! {
            msg = tele.next() => {
                match msg {
                    Some(m) => {
                        if let Ok(t) = m.body().deserialize::<Telemetry>() {
                            let mut md = model.lock().unwrap();
                            md.cpu_c = (t.valid_mask & nc_core::VALID_CPU_TEMP != 0)
                                .then_some(graus(t.cpu_temp_mc));
                            md.gpu_c = (t.valid_mask & nc_core::VALID_GPU_TEMP != 0)
                                .then_some(graus(t.gpu_temp_mc));
                        }
                    }
                    None => break,
                }
            }
            msg = changed.next() => {
                match msg {
                    Some(_) => {
                        refresh(&proxy, &model).await;
                        // A opção "Mostrar na bandeja" desligada encerra
                        // a bandeja: grava a cópia Hidden e sai.
                        if opcao_desligada(&proxy, &auto_src, &auto_dir).await {
                            return Ok(());
                        }
                    }
                    None => break,
                }
            }
            _msg = key.next() => {
                // Tecla Nitro: janela aberta fecha, fechada abre.
                toggle_janela(&session, &gui_bin).await;
            }
            o = owner.next() => {
                match o {
                    Some(None) => {
                        // Serviço fora do barramento.
                        model.lock().unwrap().service_up = false;
                    }
                    Some(Some(_)) => {
                        // Serviço (de) volta: relê tudo, sempre — se a
                        // bandeja subiu ANTES dele, a leitura inicial
                        // falhou e só este evento a refaz.
                        refresh(&proxy, &model).await;
                        if opcao_desligada(&proxy, &auto_src, &auto_dir).await {
                            return Ok(());
                        }
                    }
                    None => break,
                }
            }
            Some(h) = sn_rx.recv() => {
                tray = Some(h);
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    TrayCmd::SetPreset(id) => {
                        // A marca só muda quando o serviço confirmar —
                        // o refresh no StateChanged resolve. Recusado
                        // não marca nada.
                        let _: Result<(), zbus::Error> =
                            proxy.call("SetPreset", &(id)).await;
                    }
                    TrayCmd::OpenWindow => abrir_janela(&gui_bin),
                }
            }
        }
        // Só empurra update quando o que se vê mudou.
        if let Some(h) = &tray {
            let snap = model.lock().unwrap().snapshot();
            if snap != last_snap {
                last_snap = snap;
                h.update(|_| {}).await;
            }
        }
    }
    Ok(())
}

/// Abre/fecha a janela pela tecla Nitro: se o nome `Window1` tem dono
/// na sessão, chama `Close`; senão, abre o processo. Nunca abre duas:
/// o dono do nome é a fonte da verdade.
async fn toggle_janela(session: &zbus::Connection, gui_bin: &str) {
    let nome = WINDOW_BUS_NAME.try_into().ok();
    let tem_dono = match (zbus::fdo::DBusProxy::new(session).await, nome) {
        (Ok(d), Some(n)) => d.name_has_owner(n).await.unwrap_or(false),
        _ => false,
    };
    if tem_dono {
        if let Ok(p) = zbus::Proxy::new(
            session,
            WINDOW_BUS_NAME,
            WINDOW_PATH,
            "org.nitrocontrol.Window1",
        )
        .await
        {
            let _: Result<(), zbus::Error> = p.call("Close", &()).await;
        }
    } else {
        abrir_janela(gui_bin);
    }
}

/// Milésimos de grau para o grau mostrado — arredonda como a janela,
/// para as duas nunca discordarem de 1 °C.
fn graus(mc: i64) -> i64 {
    (mc as f64 / 1000.0).round() as i64
}

/// "Mostrar na bandeja" está desligada? Então grava a cópia oculta e
/// diz para encerrar. Vale ao iniciar, quando o serviço volta e a cada
/// mudança — a opção pode ter mudado com a bandeja fora do ar.
async fn opcao_desligada(
    proxy: &zbus::Proxy<'_>,
    src: &std::path::Path,
    dir: &std::path::Path,
) -> bool {
    match get_options(proxy).await {
        Ok(opt) if !opt.show_in_tray => {
            desligar_autostart(src, dir);
            println!("nitro-control-agent: opção desligada; saindo");
            true
        }
        _ => false,
    }
}

/// Relê o que muda junto: presets, preset ativo (confirmado), opções.
async fn refresh(proxy: &zbus::Proxy<'_>, model: &Arc<Mutex<Model>>) {
    let presets: Result<Vec<PresetInfo>, zbus::Error> = proxy.call("ListPresets", &()).await;
    let status: Result<nc_core::Status, zbus::Error> = proxy.call("GetStatus", &()).await;
    let mut m = model.lock().unwrap();
    // Falhou a leitura: a lista anterior continua — o menu não esvazia.
    if let Ok(p) = presets {
        m.presets = p;
    }
    if let Ok(s) = status {
        m.active = s.preset;
        m.service_up = true;
    }
}

async fn get_options(proxy: &zbus::Proxy<'_>) -> Result<BehaviorOptions, zbus::Error> {
    proxy.call("GetOptions", &()).await
}

/// Sobe a bandeja e tenta de novo quando o painel não tem área de
/// ícones: `NoWatcher`/`NoHost` retentam a cada `RETRY_SNI`; a tecla
/// Nitro não depende disso.
fn loop_sni(
    model: Arc<Mutex<Model>>,
    tx: UnboundedSender<TrayCmd>,
    sn_tx: UnboundedSender<ksni::Handle<NitroTray>>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .enable_io()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("nitro-control-agent: runtime da bandeja: {e}");
            return;
        }
    };
    rt.block_on(async move {
        loop {
            let tray = NitroTray {
                model: model.clone(),
                tx: tx.clone(),
            };
            match tray.spawn().await {
                Ok(h) => {
                    let _ = sn_tx.send(h);
                    // A bandeja vive até o fim do processo.
                    std::future::pending::<()>().await;
                }
                Err(e) => {
                    eprintln!("nitro-control-agent: bandeja indisponível ({e}); tentando de novo");
                    tokio::time::sleep(RETRY_SNI).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O ícone tem forma: fundo transparente nos cantos, eixo cheio e
    /// nem vazio nem uma bola cheia — e uma cor só.
    #[test]
    fn icone_e_uma_ventoinha_de_uma_cor() {
        let i = &icon_fan()[0];
        assert_eq!(i.data.len() as i32, i.width * i.height * 4);
        let alfa = |x: i32, y: i32| i.data[((y * i.width + x) * 4) as usize];
        assert_eq!(alfa(0, 0), 0);
        assert_eq!(alfa(i.width / 2, i.height / 2), 255);
        let cheios = i.data.chunks(4).filter(|p| p[0] == 255).count() as f32;
        let parte = cheios / (i.width * i.height) as f32;
        assert!((0.15..0.5).contains(&parte), "área pintada: {parte}");
        assert!(i.data.chunks(4).all(|p| p[1..] == i.data[1..4]));
    }

    #[test]
    fn temperatura_arredonda_como_a_janela() {
        assert_eq!(graus(57_600), 58);
        assert_eq!(graus(57_400), 57);
    }
}
