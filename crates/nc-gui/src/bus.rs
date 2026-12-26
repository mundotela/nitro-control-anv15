//! Worker do D-Bus: conecta no barramento do sistema, lê `GetStatus`,
//! `ListPresets` e `GetFanConfig`, assina `Telemetry`/`StateChanged` e
//! repassa tudo por um canal. Também leva os pedidos da janela
//! (`BusCmd`) aos métodos do serviço — a janela só pede, quem escreve
//! é o serviço.
//! Reconecta sozinho a cada 3 s; "Tentar de novo" acorda na hora.
//! Roda em thread própria — nada de D-Bus na thread que desenha.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use futures_lite::StreamExt;
use nc_core::fans::{FanPair, PresetInfo};
use nc_core::{BUS_NAME, Devices, OBJECT_PATH, Status, Telemetry};

/// Eventos enviados à thread de desenho.
pub enum BusEvent {
    Status(Box<Status>),
    Telemetry(Telemetry),
    Presets(Vec<PresetInfo>),
    /// Ajuste aplicado no serviço (para mostrar e editar).
    FanConfig(Box<FanPair>),
    /// Bateria, teclado e perfil lidos pelo serviço (`GetDevices`).
    Devices(Box<Devices>),
    /// Resultado de um pedido `BusCmd`: ok + mensagem de erro se houver.
    CmdDone {
        what: String,
        err: Option<String>,
    },
    /// Opções do cartão "Comportamento" (`GetOptions` — M6).
    Options(nc_core::BehaviorOptions),
    /// Serviço sumiu ou o barramento caiu.
    Down,
}

/// Pedidos que a janela manda ao serviço.
#[derive(Debug, Clone)]
pub enum BusCmd {
    SetPreset(String),
    SetFanConfig(Box<FanPair>),
    SavePreset(String, Box<FanPair>),
    DeletePreset(String),
    SetBatteryLimit(bool),
    SetUsbCharging(i64),
    SetKeyboardTimeout(bool),
    SetPowerProfile(String),
    StartCalibration,
    StopCalibration,
    SetOptions(nc_core::BehaviorOptions),
}

impl BusCmd {
    fn what(&self) -> String {
        match self {
            BusCmd::SetPreset(id) => format!("preset {id}"),
            BusCmd::SetFanConfig(_) => "ajuste".into(),
            BusCmd::SavePreset(n, _) => format!("salvar {n}"),
            BusCmd::DeletePreset(id) => format!("apagar {id}"),
            BusCmd::SetBatteryLimit(v) => {
                format!("limite de carga {}", if *v { "80%" } else { "desligado" })
            }
            BusCmd::SetUsbCharging(v) => format!("carga USB {v}"),
            BusCmd::SetKeyboardTimeout(v) => {
                format!("apagar teclado {}", if *v { "ligado" } else { "desligado" })
            }
            BusCmd::SetPowerProfile(p) => format!("perfil {}", crate::system::rotulo(p)),
            BusCmd::StartCalibration => "iniciar calibração".into(),
            BusCmd::StopCalibration => "parar calibração".into(),
            BusCmd::SetOptions(_) => "opções".into(),
        }
    }
}

const IFACE: &str = "org.nitrocontrol.Daemon1";
const RETRY: Duration = Duration::from_secs(3);

/// Devolve o emissor de comandos para a janela guardar.
pub type CmdTx = tokio::sync::mpsc::UnboundedSender<BusCmd>;

pub fn spawn(tx: Sender<BusEvent>, retry_rx: Receiver<()>) -> CmdTx {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = std::thread::Builder::new()
        .name("nc-dbus".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .enable_io()
                .build();
            match rt {
                Ok(rt) => rt.block_on(run(tx, retry_rx, cmd_rx)),
                Err(e) => eprintln!("nitro-control: runtime do D-Bus não subiu: {e}"),
            }
        });
    cmd_tx
}

async fn run(
    tx: Sender<BusEvent>,
    retry_rx: Receiver<()>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<BusCmd>,
) {
    loop {
        if let Err(e) = session(&tx, &mut cmd_rx).await {
            eprintln!("nitro-control: serviço indisponível: {e}");
        }
        let _ = tx.send(BusEvent::Down);
        // Espera o intervalo de reconexão, acordando antes se o usuário
        // pedir "Tentar de novo". recv_timeout é bloqueante de propósito:
        // esta thread não tem outro trabalho enquanto o serviço está fora.
        // Emissor solto = a janela está fechando: sem isto o laço giraria
        // sem pausa até o processo acabar.
        if let Err(RecvTimeoutError::Disconnected) = retry_rx.recv_timeout(RETRY) {
            return;
        }
    }
}

async fn session(
    tx: &Sender<BusEvent>,
    cmd_rx: &mut tokio::sync::mpsc::UnboundedReceiver<BusCmd>,
) -> zbus::Result<()> {
    // Apoio a teste: NC_GUI_SESSION_BUS=1 fala com um serviço de
    // desenvolvimento no barramento da sessão (hardware falso).
    let conn = if std::env::var_os("NC_GUI_SESSION_BUS").is_some() {
        zbus::Connection::session().await?
    } else {
        zbus::Connection::system().await?
    };
    let proxy = zbus::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, IFACE).await?;

    // Assina os sinais antes da primeira leitura: uma mudança entre as
    // duas não se perde.
    let mut tele = proxy.receive_signal("Telemetry").await?;
    let mut changed = proxy.receive_signal("StateChanged").await?;
    // NameOwnerChanged: se o serviço morre, o nome sai do barramento e
    // este fluxo avisa na hora — sem ele a janela só ficava esperando
    // sinais que nunca chegavam.
    let mut owner = proxy.receive_owner_changed().await?;

    let status: Status = proxy.call("GetStatus", &()).await?;
    let _ = tx.send(BusEvent::Status(Box::new(status)));
    refresh(&proxy, tx).await;

    loop {
        tokio::select! {
            msg = tele.next() => {
                match msg {
                    Some(msg) => {
                        if let Ok(t) = msg.body().deserialize::<Telemetry>() {
                            let _ = tx.send(BusEvent::Telemetry(t));
                        }
                    }
                    None => return Err(zbus::Error::Failure("fluxo de sinais encerrou".into())),
                }
            }
            msg = changed.next() => {
                match msg {
                    Some(_msg) => {
                        let status: Status = proxy.call("GetStatus", &()).await?;
                        let _ = tx.send(BusEvent::Status(Box::new(status)));
                        refresh(&proxy, tx).await;
                    }
                    None => return Err(zbus::Error::Failure("fluxo de sinais encerrou".into())),
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(cmd) => {
                        let what = cmd.what();
                        let r = exec(&proxy, cmd).await;
                        let err = r.err().map(|e| erro_legivel(&e.to_string()));
                        let _ = tx.send(BusEvent::CmdDone { what, err });
                    }
                    None => return Err(zbus::Error::Failure("canal de pedidos fechou".into())),
                }
            }
            o = owner.next() => {
                match o {
                    // O nome foi solto: serviço parou/morreu.
                    Some(None) => {
                        return Err(zbus::Error::Failure("serviço saiu do barramento".into()));
                    }
                    // Novo dono (reinício): os sinais seguem pelo nome.
                    Some(Some(_)) => {}
                    None => {
                        return Err(zbus::Error::Failure("fluxo de dono encerrou".into()));
                    }
                }
            }
        }
    }
}

/// Só a frase do serviço, sem o nome técnico do erro de D-Bus
/// ("org.freedesktop.DBus.Error.Failed: ...").
fn erro_legivel(texto: &str) -> String {
    match texto.split_once(": ") {
        Some((nome, frase)) if nome.starts_with("org.freedesktop.DBus.Error.") => frase.into(),
        _ => texto.into(),
    }
}

/// Dados que mudam junto com o estado: presets, ajuste aplicado e os
/// dispositivos M4 (regra 4 — a janela não lê `$NS`; `GetDevices`
/// chega na conexão e a cada `StateChanged`).
async fn refresh(proxy: &zbus::Proxy<'_>, tx: &Sender<BusEvent>) {
    if let Ok(p) = proxy
        .call::<_, _, Vec<PresetInfo>>("ListPresets", &())
        .await
    {
        let _ = tx.send(BusEvent::Presets(p));
    }
    if let Ok(c) = proxy.call::<_, _, FanPair>("GetFanConfig", &()).await {
        let _ = tx.send(BusEvent::FanConfig(Box::new(c)));
    }
    if let Ok(d) = proxy.call::<_, _, Devices>("GetDevices", &()).await {
        let _ = tx.send(BusEvent::Devices(Box::new(d)));
    }
    if let Ok(o) = proxy
        .call::<_, _, nc_core::BehaviorOptions>("GetOptions", &())
        .await
    {
        let _ = tx.send(BusEvent::Options(o));
    }
}

async fn exec(proxy: &zbus::Proxy<'_>, cmd: BusCmd) -> zbus::Result<()> {
    match cmd {
        BusCmd::SetPreset(id) => proxy.call("SetPreset", &(id)).await.map(|_: ()| ()),
        BusCmd::SetFanConfig(pair) => proxy.call("SetFanConfig", &(*pair)).await.map(|_: ()| ()),
        BusCmd::SavePreset(name, pair) => proxy
            .call("SavePreset", &(name, *pair))
            .await
            .map(|_: String| ()),
        BusCmd::DeletePreset(id) => proxy.call("DeletePreset", &(id)).await.map(|_: ()| ()),
        BusCmd::SetBatteryLimit(on) => proxy.call("SetBatteryLimit", &(on)).await.map(|_: ()| ()),
        BusCmd::SetUsbCharging(level) => {
            proxy.call("SetUsbCharging", &(level)).await.map(|_: ()| ())
        }
        BusCmd::SetKeyboardTimeout(on) => proxy
            .call("SetKeyboardTimeout", &(on))
            .await
            .map(|_: ()| ()),
        BusCmd::SetPowerProfile(name) => {
            proxy.call("SetPowerProfile", &(name)).await.map(|_: ()| ())
        }
        BusCmd::StartCalibration => proxy.call("StartCalibration", &()).await.map(|_: ()| ()),
        BusCmd::StopCalibration => proxy.call("StopCalibration", &()).await.map(|_: ()| ()),
        BusCmd::SetOptions(o) => proxy.call("SetOptions", &(o)).await.map(|_: ()| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4_erro_sem_nome_tecnico() {
        assert_eq!(
            erro_legivel("org.freedesktop.DBus.Error.Failed: Pare a calibração: antes."),
            "Pare a calibração: antes."
        );
        assert_eq!(erro_legivel("sem resposta: 5 s"), "sem resposta: 5 s");
    }
}
