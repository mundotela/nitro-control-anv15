#![forbid(unsafe_code)]

mod control;
mod dbus;
mod devices;
mod nitrokey;
mod sdnotify;
mod state;
mod suspend;
mod telemetry;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
use std::time::{Duration, Instant};

use nc_core::{BUS_NAME, ControlState, OBJECT_PATH, POLL_INTERVAL_MS, Telemetry, check_temp_mc};
use nc_hw::SysfsHw;
use nc_hw::write::{WriteCheck, check_sysfs_root};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::interval;

struct Args {
    session_bus: bool,
    /// Barramento privado de teste (mesmo caminho do modo real, com
    /// polkit e logind): exige --sysfs-root e é recusado como root.
    test_bus: Option<String>,
    sysfs_root: Option<PathBuf>,
    /// Pasta falsa de dispositivos de entrada (teste da tecla, item 17)
    /// — recusada como root como o --sysfs-root.
    input_root: Option<PathBuf>,
    /// boot_id forçado (teste do "aplicar preset ao ligar", item 18).
    boot_id: Option<String>,
    state_dir: PathBuf,
    restore_auto: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        session_bus: false,
        test_bus: None,
        sysfs_root: None,
        input_root: None,
        boot_id: None,
        state_dir: PathBuf::from("/var/lib/nitro-control"),
        restore_auto: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            // Desenvolvimento e testes: barramento da sessão e raiz falsa.
            // Não entram por variável de ambiente.
            "--session-bus" => args.session_bus = true,
            "--test-bus" => {
                let v = it.next().ok_or("--test-bus pede um endereço")?;
                args.test_bus = Some(v);
            }
            "--sysfs-root" => {
                let v = it.next().ok_or("--sysfs-root pede um caminho")?;
                args.sysfs_root = Some(PathBuf::from(v));
            }
            "--input-root" => {
                let v = it.next().ok_or("--input-root pede um caminho")?;
                args.input_root = Some(PathBuf::from(v));
            }
            "--boot-id" => {
                let v = it.next().ok_or("--boot-id pede um valor")?;
                args.boot_id = Some(v);
            }
            "--state-dir" => {
                let v = it.next().ok_or("--state-dir pede um caminho")?;
                args.state_dir = PathBuf::from(v);
            }
            // ExecStopPost do systemd: só grava 0,0 e sai.
            "--restore-auto" => args.restore_auto = true,
            "--help" | "-h" => {
                println!(
                    "nitro-controld [--session-bus | --test-bus END] [--sysfs-root CAMINHO] [--input-root CAMINHO] [--boot-id ID] [--state-dir CAMINHO] [--restore-auto]"
                );
                std::process::exit(0);
            }
            outro => return Err(format!("argumento desconhecido: {outro}")),
        }
    }
    if args.session_bus && args.test_bus.is_some() {
        return Err("--session-bus e --test-bus são exclusivos".into());
    }
    Ok(args)
}

/// `boot_id` do kernel em `/proc/sys/kernel/random/boot_id`.
/// `None` se ilegível — sem o dado não dá para distinguir boot de
/// reinício, e nesse caso vale o preset guardado (caminho seguro).
fn kernel_boot_id() -> Option<String> {
    let s = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Preset inicial considerando a opção "Aplicar o último preset ao
/// ligar" (M6): desligada, o serviço começa em Automático **só na
/// partida do notebook** (boot_id novo). Reiniciar o serviço ou
/// voltar da suspensão mantém o preset — mesmo boot_id.
/// `mesmo_boot` = `None` quando o boot_id não pôde ser lido.
fn preset_da_partida(st: &mut nc_core::ServiceState, mesmo_boot: Option<bool>) {
    let novo_boot = mesmo_boot == Some(false);
    if !st.options.apply_preset_on_boot && novo_boot {
        st.active_preset = None;
        st.fan_pair = None;
    }
}

/// UID efetivo, lido de `/proc/self/status` (2º campo da linha `Uid:`).
/// `forbid(unsafe_code)` impede `libc::geteuid`; o /proc diz a mesma
/// coisa sem código inseguro.
fn euid() -> u32 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return u32::MAX; // não sabemos: trata como não-root (caminho seguro)
    };
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(u32::MAX)
}

/// `Mutex::lock` que sobrevive a envenenamento: recupera o guard —
/// uma thread em panic não pode impedir o `0,0` da parada segura.
fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Temperatura efetiva da CPU: a maior entre `acer` e `coretemp`.
/// O coretemp passa pelo `check_temp_mc` — com o acer falhando e o
/// coretemp em 0 (fora de faixa) o resultado é "sem leitura", não 40%.
fn cpu_temp_for_control(acer: Option<i64>, coretemp_raw: Option<i64>) -> Option<i64> {
    let core = coretemp_raw.and_then(|v| check_temp_mc(v).ok());
    match (acer, core) {
        (Some(a), Some(c)) => Some(a.max(c)),
        (a, c) => a.or(c),
    }
}

/// Monta um comando de processo filho sem NOTIFY_SOCKET: o systemd
/// logava um aviso a cada chamada porque o filho herdava a variável
/// do serviço. O ambiente do serviço não muda.
fn cmd_sem_notify(prog: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(prog);
    c.args(args).env_remove("NOTIFY_SOCKET");
    c
}

fn damx_cmd() -> std::process::Command {
    cmd_sem_notify("systemctl", &["is-active", "damx-daemon.service"])
}

/// Regra 8: o DAMX está ativo? `Some(true/false)` = consulta ok;
/// `None` = não deu para saber (e nesse caso não se controla).
fn damx_status() -> Option<bool> {
    let out = damx_cmd().output().ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "active" => Some(true),
        // Resposta conhecida e não-ativa: pode controlar.
        "inactive" | "failed" | "unknown" | "deactivating" => Some(false),
        _ => None,
    }
}

/// Tarefa em segundo plano: confere o DAMX a cada 10 s sem travar o
/// ciclo (o `systemctl` bloqueia dezenas de ms). O resultado vai para
/// um atômico que o ciclo lê.
fn spawn_damx_watch(flag: Arc<AtomicI8>) {
    std::thread::Builder::new()
        .name("nc-damx".into())
        .spawn(move || {
            loop {
                let v = match damx_status() {
                    Some(true) => 1,
                    Some(false) => 0,
                    None => -1,
                };
                flag.store(v, Ordering::Relaxed);
                std::thread::sleep(Duration::from_secs(10));
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| eprintln!("nitro-controld: vigia do DAMX não subiu: {e}"));
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nitro-controld: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let as_root = euid() == 0;
    let test_bus = args.test_bus.as_deref();

    // --- Trava de segurança, ANTES de qualquer acesso ao sysfs ---
    // Sem root: só roda com --sysfs-root numa pasta falsa (e um
    // barramento que não é o do sistema). Como root: --sysfs-root,
    // --session-bus e --test-bus são recusados — a raiz falsa nunca
    // entra em produção por engano.
    let root = check_sysfs_root(args.sysfs_root.as_deref(), as_root)?;
    if as_root && (args.session_bus || test_bus.is_some()) {
        return Err("como root o serviço não aceita --session-bus nem --test-bus".into());
    }
    if as_root && (args.input_root.is_some() || args.boot_id.is_some()) {
        return Err("como root o serviço não aceita --input-root nem --boot-id".into());
    }
    if !as_root && !args.session_bus && test_bus.is_none() {
        return Err(
            "sem root o serviço exige --session-bus ou --test-bus junto com --sysfs-root".into(),
        );
    }

    // Sinais preparados antes da primeira gravação: um SIGTERM no
    // meio do arranque já cai no caminho de parada segura.
    let mut sigterm = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut sigint = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;

    let hw = Arc::new(SysfsHw::new(&root));

    // --restore-auto: só grava 0,0 e sai. Sem estado, sem D-Bus.
    // Regra 8: com o DAMX ativo não grava nada; se a consulta falhar,
    // grava o 0,0 mesmo assim (o certo é sair do modo manual).
    if args.restore_auto {
        if damx_status() == Some(true) {
            println!("nitro-controld: DAMX ativo: --restore-auto não tocou no fan_speed");
            return Ok(());
        }
        return match hw.restore_auto() {
            WriteCheck::Confirmed => {
                println!("nitro-controld: ventoinhas em automático (0,0 confirmado)");
                Ok(())
            }
            outro => Err(format!("--restore-auto: {outro:?}")),
        };
    }

    if nc_core::fans::TEST_LIMIT {
        println!(
            "nitro-controld: BINÁRIO DE TESTE: proteção da CPU a {} °C",
            nc_core::fans::PROTECT_CPU_MC / 1000
        );
    }

    let (mut st, note) = state::load_state(&args.state_dir);
    if let Some(n) = note {
        println!("nitro-controld: {n}");
    }
    // M6: "Aplicar o último preset ao ligar" desligada → Automático
    // só quando o boot_id é NOVO (partida do notebook). O boot_id
    // atual é sempre gravado — um reinício do serviço se reconhece.
    let boot = args.boot_id.clone().or_else(kernel_boot_id);
    let mesmo_boot = boot
        .as_ref()
        .map(|b| st.boot_id.as_deref() == Some(b.as_str()));
    preset_da_partida(&mut st, mesmo_boot);
    if st.boot_id != boot {
        st.boot_id = boot;
        if let Err(e) = state::save_state(&args.state_dir, &st) {
            eprintln!("nitro-controld: boot_id não gravado: {e}");
        }
    }
    let nitro_enabled = Arc::new(AtomicBool::new(st.options.nitro_key));
    let st = Arc::new(std::sync::Mutex::new(st));

    if hw.driver_present() {
        match hw.driver_version() {
            Ok(v) => println!("nitro-controld: driver linuwu_sense {v}"),
            Err(e) => println!("nitro-controld: driver presente, versão ilegível: {e}"),
        }
    } else {
        println!("nitro-controld: {}", hw.driver_note());
    }

    // Regra 8: DAMX conferido na partida e a cada 10 s em segundo
    // plano. -1 = não deu para saber; o ciclo também não controla.
    // Nos modos de teste não existe DAMX: fixo em "inativo".
    let damx = Arc::new(AtomicI8::new(0));
    if !args.session_bus && test_bus.is_none() {
        damx.store(
            match damx_status() {
                Some(true) => 1,
                Some(false) => 0,
                None => -1,
            },
            Ordering::Relaxed,
        );
        spawn_damx_watch(damx.clone());
    }
    if damx.load(Ordering::Relaxed) == 1 {
        println!("nitro-controld: damx-daemon ativo: controle de ventoinhas desligado");
    }

    let ctl = Arc::new(std::sync::Mutex::new(control::Control::from_state(
        &lock(&st),
        damx.load(Ordering::Relaxed) != 0,
    )));

    let iface = dbus::DaemonIface {
        hw: hw.clone(),
        state: st.clone(),
        ctl: ctl.clone(),
        state_dir: args.state_dir.clone(),
        // --session-bus é o modo "leve" de desenvolvimento, sem polkit;
        // --test-bus roda o caminho REAL (polkit + logind falsos).
        polkit: !args.session_bus,
        test_mode: args.session_bus || test_bus.is_some(),
        nitro_enabled: nitro_enabled.clone(),
    };

    let builder = if args.session_bus {
        zbus::connection::Builder::session()
    } else if let Some(addr) = test_bus {
        zbus::connection::Builder::address(addr)
    } else {
        zbus::connection::Builder::system()
    };

    let conn = builder
        .name(BUS_NAME)
        .serve_at(OBJECT_PATH, iface)
        .build()
        .await
        .map_err(|e| format!("conexão com o barramento: {e}"))?;

    // Vigia de suspensão fora do --session-bus (lá o hardware é falso
    // e não há logind para ouvir).
    if !args.session_bus {
        let (hw2, conn2, ctl2) = (hw.clone(), conn.clone(), ctl.clone());
        tokio::spawn(async move {
            if let Err(e) = suspend::watch(&conn2, hw2, ctl2).await {
                eprintln!("nitro-controld: vigia de suspensão: {e}");
            }
        });
    }

    println!("nitro-controld: servindo {BUS_NAME} em {OBJECT_PATH}");

    // Tecla Nitro (M6): thread separada — uma leitura travada nunca
    // atrasa o ciclo nem o WATCHDOG. O aperto chega pelo canal e o
    // sinal sai daqui, no contexto assíncrono do barramento.
    let (key_tx, mut key_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    {
        let finder = match &args.input_root {
            Some(dir) => nitrokey::EvdevFinder::em(dir),
            None => nitrokey::EvdevFinder::real(),
        };
        nitrokey::spawn(finder, nitro_enabled.clone(), move || {
            // Canal sem limite: `send` nunca bloqueia a thread da tecla.
            let _ = key_tx.send(());
        });
    }

    let mut poll = interval(Duration::from_millis(POLL_INTERVAL_MS));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut last_change_key: Option<String> = None;
    let mut last_power: Option<String> = None;
    let mut ready_sent = false;

    loop {
        tokio::select! {
            _ = poll.tick() => {
                let mut t = telemetry::collect(&hw);
                // CPU efetiva (controle e exibição): a maior entre
                // acer e coretemp, cada uma já com checagem de faixa
                // (regras 3 e 4 — um coretemp em 0 não vira 40%).
                let acer = (t.valid_mask & nc_core::VALID_CPU_TEMP != 0)
                    .then_some(t.cpu_temp_mc);
                match cpu_temp_for_control(acer, hw.coretemp_mc().ok()) {
                    Some(v) => {
                        t.cpu_temp_mc = v;
                        t.valid_mask |= nc_core::VALID_CPU_TEMP;
                    }
                    None => {
                        t.cpu_temp_mc = 0;
                        t.valid_mask &= !nc_core::VALID_CPU_TEMP;
                    }
                }
                let suspended_gpu = hw
                    .nvidia_runtime_status()
                    .map(|s| s == "suspended")
                    .unwrap_or(false);
                let damx_now = damx.load(Ordering::Relaxed);
                let can_write = damx_now == 0;
                let decision = {
                    let sample = control::Control::sample(&t, suspended_gpu);
                    let mut c = lock(&ctl);
                    c.can_write = can_write;
                    c.damx_unknown = damx_now < 0;
                    c.tick(&hw, &sample)
                };
                // O pedido publicado é a leitura fresca do ciclo (sem
                // os 5 s do cache de detecção).
                if let Some((c, g)) = lock(&ctl).last_seen {
                    t.req_cpu_pct = i64::from(c);
                    t.req_gpu_pct = i64::from(g);
                }
                t.curve_cpu_mc = decision.cpu_used_mc.unwrap_or(0);
                t.curve_gpu_mc = decision.gpu_used_mc.unwrap_or(0);
                t.control = if !can_write {
                    ControlState::DamxActive
                } else if decision.cooling_failed {
                    ControlState::CoolingFailed
                } else if decision.protection {
                    ControlState::Protection
                } else if decision.sensor_bad {
                    ControlState::SensorInvalid
                } else {
                    ControlState::Normal
                };
                for n in &decision.notes {
                    if t.note.is_empty() {
                        t.note = n.clone();
                    } else {
                        t.note = format!("{}; {n}", t.note);
                    }
                }
                if let Err(e) = dbus::emit_telemetry(&conn, &t).await {
                    eprintln!("nitro-controld: Telemetry não emitida: {e}");
                }
                // Regra 7: só mudança de fonte/perfil regrava o alvo mesmo
                // que fan_speed já o mostre. A chave de estado abaixo não
                // serve: ela inclui o próprio fan_speed e dobraria cada
                // gravação.
                let power = telemetry::power_key(&hw);
                let power_changed = last_power.as_ref().is_some_and(|l| *l != power);
                last_power = Some(power);
                if power_changed {
                    lock(&ctl).force_reapply();
                }
                // M4: dispositivos (bateria, teclado, perfil) no mesmo
                // lock que as ventoinhas — uma troca de perfil nunca
                // cruza com uma gravação (item 9). `can_write` zera
                // durante a suspensão e com o DAMX por perto: nesses
                // momentos o tick só lê, nunca grava.
                let dev_notes = {
                    let saved = lock(&st).options.clone();
                    let mut c = lock(&ctl);
                    let writable = can_write && !c.suspended;
                    devices::devices_tick(
                        &mut c.dev,
                        &hw,
                        &saved,
                        writable,
                        Instant::now(),
                        power_changed,
                    )
                };
                for n in dev_notes {
                    println!("nitro-controld: {n}");
                }
                if let Some(key) = state_change_key(&hw, &t, &ctl, &decision)
                    && last_change_key.as_deref() != Some(key.as_str())
                {
                    println!("nitro-controld: estado mudou: {key}");
                    if let Err(e) = dbus::emit_state_changed(&conn, &key).await {
                        eprintln!("nitro-controld: StateChanged não emitido: {e}");
                    }
                    last_change_key = Some(key);
                }
                // READY=1 só depois do primeiro ciclo completo, e
                // WATCHDOG=1 a cada ciclo que terminou — não por um
                // relógio à parte (regra do systemd no ARQUITETURA).
                if !ready_sent {
                    sdnotify::notify("READY=1");
                    ready_sent = true;
                }
                sdnotify::notify("WATCHDOG=1");
            }
            _ = key_rx.recv() => {
                // O sinal não carrega conteúdo — nenhum código de
                // tecla sai do serviço (regra da M6).
                if let Err(e) = dbus::emit_nitro_key(&conn).await {
                    eprintln!("nitro-controld: NitroKeyPressed não emitido: {e}");
                }
            }
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    // Parada segura (regra 5): grava 0,0 em qualquer saída normal —
    // exceto com o DAMX no comando (regra 8), que é quem decide lá.
    if damx.load(Ordering::Relaxed) == 1 {
        println!("nitro-controld: encerrando; DAMX ativo, fan_speed não tocado");
    } else {
        match control::Control::safe_stop(&hw) {
            WriteCheck::Confirmed => {
                println!("nitro-controld: encerrando; ventoinhas em automático")
            }
            outro => eprintln!("nitro-controld: encerrando; 0,0 não confirmado: {outro:?}"),
        }
    }
    Ok(())
}

/// Frase que muda quando algo observado muda (perfil, fonte, driver,
/// `fan_speed` por fora, preset, proteção).
fn state_change_key(
    hw: &SysfsHw,
    t: &Telemetry,
    ctl: &std::sync::Mutex<control::Control>,
    decision: &nc_core::fans::Decision,
) -> Option<String> {
    let base = telemetry::state_change_key(hw, t)?;
    let (preset, prot, fail, dev) = {
        let c = lock(ctl);
        (
            c.preset_name.clone(),
            c.protection,
            c.cooling_failed,
            c.dev.key(),
        )
    };
    Some(
        format!(
            "{base} preset={preset} protecao={} falha={} {dev}",
            prot, fail
        ) + if decision.protection { " max" } else { "" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 9: o coretemp entra com checagem de faixa. Com o acer
    /// falhando e o coretemp em 0, o resultado é "sem leitura" —
    /// antes, um coretemp em 0 fazia o serviço pedir ~40%.
    #[test]
    fn item09_coretemp_fora_de_faixa_nao_vale() {
        assert_eq!(cpu_temp_for_control(None, Some(0)), None);
        // Leitura de fantasma negativa também é descartada.
        assert_eq!(cpu_temp_for_control(None, Some(-5_000)), None);
    }

    /// Item 9: com as duas fontes, vale a maior.
    #[test]
    fn item09_cpu_efetiva_e_a_maior() {
        assert_eq!(
            cpu_temp_for_control(Some(50_000), Some(58_000)),
            Some(58_000)
        );
        assert_eq!(
            cpu_temp_for_control(Some(58_000), Some(50_000)),
            Some(58_000)
        );
        // Só uma fonte: vale ela.
        assert_eq!(cpu_temp_for_control(Some(58_000), None), Some(58_000));
        assert_eq!(cpu_temp_for_control(None, Some(60_000)), Some(60_000));
        assert_eq!(cpu_temp_for_control(None, None), None);
    }

    /// Item 18: "Aplicar o último preset ao ligar" desligada →
    /// Automático só em boot_id NOVO (partida do notebook). Mesmo
    /// boot_id (reinício do serviço, volta da suspensão) mantém o
    /// preset. Boot_id ilegível mantém o preset — caminho seguro.
    /// Com a opção LIGADA, até boot novo mantém o preset.
    #[test]
    fn m6_preset_da_partida_boot_id() {
        let base = || nc_core::ServiceState {
            active_preset: Some("jogo".into()),
            fan_pair: Some(nc_core::fans::FanPair {
                cpu: nc_core::fans::FanSpec::fixed(60),
                gpu: nc_core::fans::FanSpec::fixed(55),
            }),
            options: nc_core::Options {
                apply_preset_on_boot: false,
                ..Default::default()
            },
            boot_id: Some("boot-a".into()),
            ..Default::default()
        };
        // Opção desligada + boot novo → Automático.
        let mut st = base();
        preset_da_partida(&mut st, Some(false));
        assert_eq!(st.active_preset, None);
        assert_eq!(st.fan_pair, None);
        // Opção desligada + mesmo boot → preset mantido.
        let mut st = base();
        preset_da_partida(&mut st, Some(true));
        assert_eq!(st.active_preset.as_deref(), Some("jogo"));
        // Opção desligada + boot_id ilegível → preset mantido.
        let mut st = base();
        preset_da_partida(&mut st, None);
        assert_eq!(st.active_preset.as_deref(), Some("jogo"));
        // Opção LIGADA + boot novo → preset mantido.
        let mut st = base();
        st.options.apply_preset_on_boot = true;
        preset_da_partida(&mut st, Some(false));
        assert_eq!(st.active_preset.as_deref(), Some("jogo"));
    }

    /// Pendência da M3: o filho `systemctl` não herda NOTIFY_SOCKET
    /// (sem a remoção, cada consulta gerava um aviso no journal).
    /// `env_remove` aparece em `get_envs` como (chave, None).
    #[test]
    fn cmd_sem_notify_remove_a_variavel_do_filho() {
        let c = cmd_sem_notify("sh", &["-c", "true"]);
        let envs: Vec<_> = c.get_envs().collect();
        assert_eq!(envs, [(std::ffi::OsStr::new("NOTIFY_SOCKET"), None)]);
    }

    /// O comando do vigia usa o helper e os args certos.
    #[test]
    fn damx_cmd_e_systemctl_is_active() {
        let c = damx_cmd();
        assert_eq!(c.get_program(), "systemctl");
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["is-active", "damx-daemon.service"]);
        let envs: Vec<_> = c.get_envs().collect();
        assert_eq!(envs, [(std::ffi::OsStr::new("NOTIFY_SOCKET"), None)]);
    }
}
