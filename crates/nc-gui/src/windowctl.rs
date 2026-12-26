//! Janela única por sessão (M6): a primeira instância fica com o nome
//! `org.nitrocontrol.Window1` no D-Bus do usuário e serve `Close`
//! (fecha) e `Show` (pede foco — o COSMIC pode negar, e não se
//! insiste nem se abre outra). A segunda instância chama `Show` na
//! que já existe e sai. Sem barramento de sessão a janela sobe
//! mesmo assim — a trava só não existe.
//!
//! É a bandeja quem chama: tecla Nitro e "Abrir Nitro Control".

use std::sync::mpsc::{Receiver, Sender};

use nc_core::{WINDOW_BUS_NAME, WINDOW_PATH};
use zbus::object_server::SignalEmitter;

/// O que o `Close`/`Show` do barramento pedem à thread de desenho.
pub enum WinEvt {
    Close,
    Show,
}

/// Tempo para a janela fechar pelo caminho normal depois do `Close`.
const FOLGA_FECHAR: std::time::Duration = std::time::Duration::from_millis(800);

struct WindowIface {
    tx: Sender<WinEvt>,
}

#[zbus::interface(name = "org.nitrocontrol.Window1")]
impl WindowIface {
    async fn close(&self, #[zbus(signal_emitter)] _e: SignalEmitter<'_>) {
        let _ = self.tx.send(WinEvt::Close);
        // Minimizada, a janela não recebe quadros do COSMIC e o pedido
        // acima ficaria parado até ela voltar. A janela não guarda nada
        // ao fechar, então encerrar o processo depois de uma folga é o
        // mesmo que fechá-la.
        std::thread::spawn(|| {
            std::thread::sleep(FOLGA_FECHAR);
            std::process::exit(0);
        });
    }
    async fn show(&self, #[zbus(signal_emitter)] _e: SignalEmitter<'_>) {
        let _ = self.tx.send(WinEvt::Show);
    }
}

/// Resultado da reivindicação do nome da janela.
pub enum Claim {
    /// Nome nosso: canal dos pedidos `Close`/`Show`.
    Owner(Receiver<WinEvt>),
    /// Já existe janela nesta sessão.
    Taken,
    /// Sem barramento de sessão — a trava não existe e a janela sobe.
    Unavailable,
}

/// Reivindica o nome da janela. `Taken` faz o chamador pedir `Show`
/// na existente e sair — a janela é uma só por sessão.
pub fn claim() -> Claim {
    let (evt_tx, evt_rx) = std::sync::mpsc::channel::<WinEvt>();
    // 0 = falhou/indisponível, 1 = nosso, 2 = já tem dono.
    let (res_tx, res_rx) = std::sync::mpsc::channel::<u8>();
    let _ = std::thread::Builder::new()
        .name("nc-windowctl".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
            {
                Ok(rt) => rt,
                Err(_) => {
                    let _ = res_tx.send(0);
                    return;
                }
            };
            rt.block_on(async move {
                macro_rules! falha {
                    ($($a:tt)*) => {{
                        eprintln!($($a)*);
                        let _ = res_tx.send(0);
                        std::future::pending::<()>().await;
                        unreachable!()
                    }};
                }
                let conn = match zbus::Connection::session().await {
                    Ok(c) => c,
                    Err(e) => falha!("nitro-control: barramento de sessão indisponível ({e}); janela única desligada"),
                };
                let serve = conn
                    .object_server()
                    .at(WINDOW_PATH, WindowIface { tx: evt_tx })
                    .await;
                if let Err(e) = serve {
                    falha!("nitro-control: objeto da janela não subiu: {e}");
                }
                let fdo = match zbus::fdo::DBusProxy::new(&conn).await {
                    Ok(f) => f,
                    Err(e) => falha!("nitro-control: proxy do barramento: {e}"),
                };
                let nome: zbus::names::WellKnownName<'_> = match WINDOW_BUS_NAME.try_into() {
                    Ok(n) => n,
                    Err(e) => falha!("nitro-control: nome inválido: {e:?}"),
                };
                match fdo
                    .request_name(nome, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE)
                    .await
                {
                    Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {
                        let _ = res_tx.send(1);
                    }
                    _ => {
                        // Já existe janela — o chamador pede Show nela.
                        let _ = res_tx.send(2);
                        return;
                    }
                }
                // Nome reivindicado: vive até o fim do processo.
                std::future::pending::<()>().await;
            });
        });
    match res_rx.recv() {
        Ok(1) => Claim::Owner(evt_rx),
        Ok(2) => Claim::Taken,
        _ => Claim::Unavailable,
    }
}

/// Já existe uma janela nesta sessão: pede `Show` a ela. Devolve
/// `true` quando havia dono — o chamador sai; a janela é uma só.
pub fn show_existente() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
        {
            Ok(rt) => rt,
            Err(_) => {
                let _ = tx.send(false);
                return;
            }
        };
        rt.block_on(async move {
            let conn = match zbus::Connection::session().await {
                Ok(c) => c,
                Err(_) => {
                    let _ = tx.send(false);
                    return;
                }
            };
            let Ok(p) = zbus::Proxy::new(
                &conn,
                WINDOW_BUS_NAME,
                WINDOW_PATH,
                "org.nitrocontrol.Window1",
            )
            .await
            else {
                let _ = tx.send(false);
                return;
            };
            let r: Result<(), zbus::Error> = p.call("Show", &()).await;
            let _ = tx.send(r.is_ok());
        });
    });
    rx.recv().unwrap_or(false)
}
