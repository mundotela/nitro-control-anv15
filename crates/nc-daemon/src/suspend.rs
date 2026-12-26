//! Suspensão (regra 6): antes de dormir grava `0,0`; ao acordar, espera
//! leituras válidas e o ciclo reaplica o preset. Usa `PrepareForSleep`
//! do logind com inibidor do tipo `delay`.
//!
//! O detalhe que salva: a marca "suspenso" no `Control` é colocada
//! **antes** de gravar o `0,0` e de soltar o inibidor. Sem ela, o ciclo
//! veria `fan_speed` diferente do alvo e regravaria o preset antes de a
//! máquina dormir — desfazendo o `0,0` em menos de 1 s.
//!
//! O sinal é assinado antes de pedir o inibidor (sem janela para perder
//! um `PrepareForSleep`), e se o fluxo de sinais acabar o vigia
//! reconecta.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_lite::StreamExt;
use nc_hw::SysfsHw;
use nc_hw::write::WriteCheck;
use zbus::OwnedFd;

use crate::control::Control;
use crate::lock;

const LOGIN1: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";

/// Vigia permanente: uma sessão por vez; se o fluxo de sinais terminar
/// (logind reiniciado, barramento instável), reconecta depois de 3 s.
pub async fn watch(
    conn: &zbus::Connection,
    hw: Arc<SysfsHw>,
    ctl: Arc<Mutex<Control>>,
) -> zbus::Result<()> {
    loop {
        if let Err(e) = session(conn, &hw, &ctl).await {
            eprintln!("nitro-controld: vigia de suspensão: {e}; reconectando");
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}

async fn session(conn: &zbus::Connection, hw: &SysfsHw, ctl: &Mutex<Control>) -> zbus::Result<()> {
    let proxy = zbus::Proxy::new(conn, LOGIN1, LOGIN1_PATH, LOGIN1_MANAGER).await?;
    // Assina o sinal ANTES de pedir o inibidor: um PrepareForSleep
    // emitido entre as duas chamadas não se perde.
    let mut sig = proxy.receive_signal("PrepareForSleep").await?;
    let mut fd = inhibit(&proxy).await;
    if fd.is_none() {
        eprintln!("nitro-controld: inibidor de suspensão não obtido");
    }
    // Se o vigia caiu durante a suspensão, o aviso de volta se perdeu:
    // sem esta consulta o serviço ficaria "suspenso" para sempre.
    if lock(ctl).suspended && !proxy.get_property::<bool>("PreparingForSleep").await? {
        lock(ctl).resume();
        println!("nitro-controld: retorno da suspensão (aviso perdido): reaplicando preset");
    }
    while let Some(msg) = sig.next().await {
        let sleeping: bool = match msg.body().deserialize() {
            Ok(b) => b,
            Err(_) => continue,
        };
        if sleeping {
            // Marca "suspenso" sob o mesmo lock do ciclo — primeiro —
            // depois grava 0,0 e só então solta o inibidor.
            let damx_no_comando = {
                let mut c = lock(ctl);
                c.suspend();
                !c.can_write && !c.damx_unknown
            };
            // Regra 8: com o DAMX ativo não grava nada, nem 0,0.
            if damx_no_comando {
                println!("nitro-controld: suspensão: DAMX ativo, fan_speed não tocado");
            } else {
                match hw.restore_auto() {
                    WriteCheck::Confirmed => {
                        println!("nitro-controld: suspensão: ventoinhas em automático")
                    }
                    outro => eprintln!("nitro-controld: suspensão: 0,0 não confirmado: {outro:?}"),
                }
            }
            // Solta o inibidor: o delay acaba e o sistema dorme.
            drop(fd.take());
        } else {
            // Voltou: retoma o inibidor e limpa a marca — o Control
            // espera leituras válidas e o ciclo reaplica o preset.
            fd = inhibit(&proxy).await;
            lock(ctl).resume();
            println!("nitro-controld: retorno da suspensão: reaplicando preset");
        }
    }
    Err(zbus::Error::Failure(
        "fluxo PrepareForSleep encerrou".into(),
    ))
}

async fn inhibit(proxy: &zbus::Proxy<'_>) -> Option<OwnedFd> {
    proxy
        .call::<_, _, OwnedFd>(
            "Inhibit",
            &(
                "sleep",
                "nitro-controld",
                "Ventoinhas em automático antes de suspender",
                "delay",
            ),
        )
        .await
        .ok()
}
