//! Item 4: o mesmo caminho do modo real, sem root. Um `dbus-daemon`
//! privado recebe o serviço via `--test-bus`, com polkit e logind
//! falsos servidos por este teste. O teste também cobre os itens 1,
//! 2 e 3, que só apareciam no modo real: o serviço subir e ficar de
//! pé é o item 1 (`tokio::spawn` no lugar de `spawn_local`), o pedido
//! autorizado é o item 2 (interface correta do `CheckAuthorization`)
//! e o bloco `PrepareForSleep` é o item 3. Prova que:
//!
//! - o serviço sobe e serve o nome;
//! - pedido autorizado pelo polkit grava no fan_speed falso;
//! - pedido negado NÃO grava;
//! - sem polkit no barramento, NÃO grava;
//! - `PrepareForSleep(true)` deixa `0,0` por pelo menos 5 s (o ciclo
//!   não desfaz o automático antes de a máquina dormir);
//! - `PrepareForSleep(false)` reaplica o preset depois de leituras
//!   válidas.
//!
//! Item 14: `NOTIFY_SOCKET` aponta para um socket UNIX do teste e
//! prova que `READY=1` sai uma vez, depois do primeiro ciclo, e que
//! `WATCHDOG=1` sai de novo a cada ciclo terminado.
//!
//! Sem `dbus-daemon` na máquina o teste avisa e passa — na máquina de
//! desenvolvimento ele existe e o teste roda de verdade.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use zbus::{OwnedFd, OwnedVariant};

/// `CheckAuthorization` do polkit, respondendo conforme a chave
/// compartilhada com o teste.
struct FakePolkit {
    ok: Arc<AtomicBool>,
}

#[zbus::interface(interface = "org.freedesktop.PolicyKit1.Authority")]
impl FakePolkit {
    async fn check_authorization(
        &self,
        _subject: (String, HashMap<String, OwnedVariant>),
        _action_id: String,
        _details: HashMap<String, String>,
        _flags: u32,
        _cancellation_id: String,
    ) -> (bool, bool, HashMap<String, String>) {
        (self.ok.load(Ordering::SeqCst), false, HashMap::new())
    }
}

/// `Inhibit` do logind: devolve um fd qualquer (o serviço só o segura
/// e o solta na suspensão).
struct FakeLogin1;

#[zbus::interface(interface = "org.freedesktop.login1.Manager")]
impl FakeLogin1 {
    async fn inhibit(
        &self,
        _what: String,
        _who: String,
        _why: String,
        _mode: String,
    ) -> zbus::fdo::Result<OwnedFd> {
        let (r, _w) = std::io::pipe().map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(std::os::fd::OwnedFd::from(r).into())
    }
}

struct Limpeza(Vec<Child>, Vec<PathBuf>);

impl Limpeza {
    fn new() -> Self {
        Self(Vec::new(), Vec::new())
    }
}

impl Drop for Limpeza {
    fn drop(&mut self) {
        for mut c in self.0.drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
        for d in self.1.drain(..) {
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}

fn tmpdir(nome: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nc-testbus-{nome}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    dir
}

/// Árvore mínima do hardware falso (temperaturas mornas, ventoinhas
/// girando): nitro_sense + hwmon "acer".
fn fake_sysfs(dir: &Path) {
    let ns = dir.join(nc_hw::NITRO_SENSE_REL);
    std::fs::create_dir_all(&ns).expect("ns");
    std::fs::write(ns.join("version"), "25.701\n").expect("version");
    std::fs::write(ns.join("fan_speed"), "0,0\n").expect("fan_speed");
    let hm = dir.join("sys/class/hwmon/hwmon4");
    std::fs::create_dir_all(&hm).expect("hwmon");
    std::fs::write(hm.join("name"), "acer\n").expect("name");
    std::fs::write(hm.join("temp1_input"), "50000\n").expect("t1");
    std::fs::write(hm.join("temp2_input"), "45000\n").expect("t2");
    std::fs::write(hm.join("fan1_input"), "3000\n").expect("f1");
    std::fs::write(hm.join("fan2_input"), "3000\n").expect("f2");
}

/// Acréscimos da M4 na árvore falsa: os arquivos de dispositivo, o
/// perfil do firmware, ACAD e BAT1.
fn fake_sysfs_m4(dir: &Path) {
    let ns = dir.join(nc_hw::NITRO_SENSE_REL);
    std::fs::write(ns.join("battery_limiter"), "0\n").expect("lim");
    std::fs::write(ns.join("battery_calibration"), "0\n").expect("cal");
    std::fs::write(ns.join("usb_charging"), "-1\n").expect("usb");
    std::fs::write(ns.join("backlight_timeout"), "0\n").expect("kbd");
    let acpi = dir.join("sys/firmware/acpi");
    std::fs::create_dir_all(&acpi).expect("acpi");
    std::fs::write(acpi.join("platform_profile"), "balanced\n").expect("prof");
    std::fs::write(
        acpi.join("platform_profile_choices"),
        "low-power quiet balanced balanced-performance\n",
    )
    .expect("choices");
    let ps = dir.join("sys/class/power_supply");
    std::fs::create_dir_all(ps.join("ACAD")).expect("ACAD");
    std::fs::write(ps.join("ACAD/online"), "1\n").expect("online");
    std::fs::create_dir_all(ps.join("BAT1")).expect("BAT1");
    std::fs::write(ps.join("BAT1/capacity"), "60\n").expect("cap");
    std::fs::write(ps.join("BAT1/status"), "Discharging\n").expect("status");
}

fn dev_file(dir: &Path, nome: &str) -> String {
    std::fs::read_to_string(dir.join(nc_hw::NITRO_SENSE_REL).join(nome))
        .unwrap_or_else(|_| "<ausente>".into())
}

fn fan_speed(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed")).expect("fan_speed")
}

/// Espera até `ms` ms por `cond()`. Devolve se conseguiu.
async fn until<F: FnMut() -> bool>(ms: u64, mut cond: F) -> bool {
    let fim = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < fim {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    cond()
}

/// `dbus-daemon` privado: devolve o endereço lido do stdout.
fn private_bus(limpeza: &mut Limpeza) -> Option<String> {
    let mut c = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut line = String::new();
    let n = c
        .stdout
        .as_mut()
        .map(|o| {
            let mut r = BufReader::new(o);
            r.read_line(&mut line).unwrap_or(0)
        })
        .unwrap_or(0);
    if n == 0 {
        let _ = c.kill();
        return None;
    }
    let addr = line.trim().split(',').next().unwrap_or("").to_string();
    if addr.is_empty() {
        let _ = c.kill();
        return None;
    }
    limpeza.0.push(c);
    Some(addr)
}

#[tokio::test(flavor = "current_thread")]
async fn item04_mesmo_caminho_do_modo_real() {
    let mut limpeza = Limpeza::new();
    let Some(addr) = private_bus(&mut limpeza) else {
        eprintln!("item04: dbus-daemon ausente; teste não rodou");
        return;
    };

    // --- Árvore falsa + serviço ---
    let sys = tmpdir("sys");
    let stated = tmpdir("state");
    limpeza.1.push(sys.clone());
    limpeza.1.push(stated.clone());
    fake_sysfs(&sys);
    // Item 14: NOTIFY_SOCKET do teste — recebe READY=1/WATCHDOG=1.
    let notify_dir = tmpdir("notify");
    let notify_path = notify_dir.join("sock");
    limpeza.1.push(notify_dir);
    let notify_sock = std::os::unix::net::UnixDatagram::bind(&notify_path).expect("notify sock");
    let (tx_notify, rx_notify) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n) = notify_sock.recv(&mut buf) {
            if tx_notify
                .send(String::from_utf8_lossy(&buf[..n]).to_string())
                .is_err()
            {
                break;
            }
        }
    });
    let daemon = Command::new(env!("CARGO_BIN_EXE_nitro-controld"))
        .env("NOTIFY_SOCKET", &notify_path)
        .args([
            "--test-bus",
            &addr,
            "--sysfs-root",
            sys.to_str().expect("utf8"),
            "--state-dir",
            stated.to_str().expect("utf8"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("sobe o serviço");
    limpeza.0.push(daemon);

    // Cliente + login1 falso (antes da prova de suspensão).
    let client = zbus::connection::Builder::address(&*addr)
        .build()
        .await
        .expect("cliente");
    let login1 = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.login1")
        .serve_at("/org/freedesktop/login1", FakeLogin1)
        .build()
        .await
        .expect("login1");

    // O serviço sobe e serve o nome.
    let mut pronto = false;
    let fim = Instant::now() + Duration::from_secs(10);
    while Instant::now() < fim && !pronto {
        pronto = client
            .call_method(
                Some(nc_core::BUS_NAME),
                nc_core::OBJECT_PATH,
                Some("org.nitrocontrol.Daemon1"),
                "GetStatus",
                &(),
            )
            .await
            .is_ok();
        if !pronto {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    assert!(pronto, "serviço não respondeu GetStatus em 10 s");

    let set_preset = |id: &str| {
        let client = client.clone();
        let id = id.to_string();
        async move {
            client
                .call_method(
                    Some(nc_core::BUS_NAME),
                    nc_core::OBJECT_PATH,
                    Some("org.nitrocontrol.Daemon1"),
                    "SetPreset",
                    &id,
                )
                .await
                .map(|_| ())
        }
    };

    // Sem polkit no barramento: pedido negado e nada gravado.
    assert!(set_preset("maximo").await.is_err());
    assert_eq!(fan_speed(&sys), "0,0\n", "polkit ausente gravou");

    // Polkit presente mas negando: continua negado.
    let auth = Arc::new(AtomicBool::new(false));
    let _polkit = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.PolicyKit1")
        .serve_at(
            "/org/freedesktop/PolicyKit1/Authority",
            FakePolkit { ok: auth.clone() },
        )
        .build()
        .await
        .expect("polkit");
    assert!(set_preset("maximo").await.is_err());
    assert_eq!(fan_speed(&sys), "0,0\n", "polkit negado gravou");

    // Autorizado: grava o preset (Máximo = 100,100).
    auth.store(true, Ordering::SeqCst);
    set_preset("maximo").await.expect("preset autorizado");
    let gravou = until(3_000, || fan_speed(&sys) == "100,100\n").await;
    assert!(gravou, "pedido autorizado não virou fan_speed");

    // PrepareForSleep(true): 0,0 — e tem que ficar 0,0 por ≥5 s
    // (o ciclo não pode desfazer o automático antes de dormir).
    login1
        .emit_signal(
            Option::<&str>::None,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            &true,
        )
        .await
        .expect("emit sleep");
    let zerou = until(3_000, || fan_speed(&sys) == "0,0\n").await;
    assert!(zerou, "suspensão não gravou 0,0");
    let fim = Instant::now() + Duration::from_secs(5);
    while Instant::now() < fim {
        assert_eq!(fan_speed(&sys), "0,0\n", "ciclo desfez o 0,0");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    // PrepareForSleep(false): o preset volta depois de leituras
    // válidas (resume_hold = 2 ciclos).
    login1
        .emit_signal(
            Option::<&str>::None,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            &false,
        )
        .await
        .expect("emit wake");
    let voltou = until(6_000, || fan_speed(&sys) == "100,100\n").await;
    assert!(voltou, "preset não foi reaplicado após o retorno");

    // Item 14: READY=1 sai uma vez (depois do primeiro ciclo) e
    // WATCHDOG=1 sai de novo a cada ciclo terminado — nesta altura o
    // serviço já rodou vários ciclos de 1 s.
    let mut ready = 0;
    let mut watchdog = 0;
    let fim = Instant::now() + Duration::from_millis(500);
    while Instant::now() < fim {
        match rx_notify.try_recv() {
            Ok(m) if m == "READY=1" => ready += 1,
            Ok(m) if m == "WATCHDOG=1" => watchdog += 1,
            Ok(_) => {}
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    assert_eq!(ready, 1, "READY=1 tinha que sair exatamente uma vez");
    assert!(watchdog >= 2, "WATCHDOG=1 por ciclo: recebidos {watchdog}");
}

/// M4: os seis métodos novos pelo mesmo caminho do modo real.
/// Prova, com polkit falso e hardware falso LENTO (cada gravação no
/// `--sysfs-root` demora 500 ms):
///
/// - `GetDevices` publica o estado lido (USB -1 → desconhecido);
/// - cada método negado NÃO grava e devolve erro;
/// - cada método autorizado grava no arquivo certo;
/// - valores fora do permitido são recusados antes de gravar;
/// - calibração pelo barramento: inicia, trava o limite, para com 0;
/// - mesmo com gravações de 500 ms o ciclo das ventoinhas e o
///   WATCHDOG continuam saindo.
#[tokio::test(flavor = "current_thread")]
async fn item15_m4_dispositivos_autorizados_negados() {
    let mut limpeza = Limpeza::new();
    let Some(addr) = private_bus(&mut limpeza) else {
        eprintln!("item15: dbus-daemon ausente; teste não rodou");
        return;
    };
    let sys = tmpdir("sys-m4");
    let stated = tmpdir("state-m4");
    limpeza.1.push(sys.clone());
    limpeza.1.push(stated.clone());
    fake_sysfs(&sys);
    fake_sysfs_m4(&sys);

    // NOTIFY_SOCKET do teste: o WATCHDOG tem que continuar saindo
    // durante as gravações lentas (500 ms cada).
    let notify_dir = tmpdir("notify-m4");
    let notify_path = notify_dir.join("sock");
    limpeza.1.push(notify_dir);
    let notify_sock = std::os::unix::net::UnixDatagram::bind(&notify_path).expect("notify sock");
    let wd_ts = Arc::new(std::sync::Mutex::new(Vec::<Instant>::new()));
    let wd_ts2 = wd_ts.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n) = notify_sock.recv(&mut buf) {
            if String::from_utf8_lossy(&buf[..n]) == "WATCHDOG=1" {
                wd_ts2.lock().expect("wd").push(Instant::now());
            }
        }
    });
    let daemon = Command::new(env!("CARGO_BIN_EXE_nitro-controld"))
        .env("NOTIFY_SOCKET", &notify_path)
        // Hardware falso lento: 500 ms por gravação.
        .env("NC_HW_SLOW_MS", "500")
        .args([
            "--test-bus",
            &addr,
            "--sysfs-root",
            sys.to_str().expect("utf8"),
            "--state-dir",
            stated.to_str().expect("utf8"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("sobe o serviço");
    limpeza.0.push(daemon);

    let client = zbus::connection::Builder::address(&*addr)
        .build()
        .await
        .expect("cliente");
    let _login1 = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.login1")
        .serve_at("/org/freedesktop/login1", FakeLogin1)
        .build()
        .await
        .expect("login1");
    let auth = Arc::new(AtomicBool::new(false));
    let _polkit = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.PolicyKit1")
        .serve_at(
            "/org/freedesktop/PolicyKit1/Authority",
            FakePolkit { ok: auth.clone() },
        )
        .build()
        .await
        .expect("polkit");

    async fn call(
        client: &zbus::Connection,
        metodo: &str,
        args: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Result<zbus::Message> {
        client
            .call_method(
                Some(nc_core::BUS_NAME),
                nc_core::OBJECT_PATH,
                Some("org.nitrocontrol.Daemon1"),
                metodo,
                args,
            )
            .await
    }

    // O nome entra no barramento antes do primeiro ciclo: até ele ler o
    // hardware, `GetDevices` pode responder "desconhecido". Espere a
    // leitura, e não só a resposta.
    let mut lido = None;
    let fim = Instant::now() + Duration::from_secs(20);
    while Instant::now() < fim && lido.is_none() {
        lido = match call(&client, "GetDevices", &()).await {
            Ok(m) => m
                .body()
                .deserialize::<nc_core::Devices>()
                .ok()
                .filter(|d| d.battery_limit.known),
            Err(_) => None,
        };
        if lido.is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let devs = lido.expect("GetDevices sem leitura do hardware em 20 s");
    assert_eq!(devs.battery_limit, nc_core::DevNum::known(0));
    assert!(!devs.usb_charging.known, "-1 tinha que virar desconhecido");
    assert_eq!(devs.profile, "balanced");
    assert_eq!(devs.power_source, "ac");
    assert_eq!(devs.allowed_profiles.len(), 4);

    // Polkit negando: os seis métodos erram e NADA grava.
    for r in [
        call(&client, "SetBatteryLimit", &true).await,
        call(&client, "SetUsbCharging", &10i64).await,
        call(&client, "SetKeyboardTimeout", &true).await,
        call(&client, "SetPowerProfile", &"quiet").await,
        call(&client, "StartCalibration", &()).await,
        call(&client, "StopCalibration", &()).await,
    ] {
        assert!(r.is_err(), "método passou sem autorização");
    }
    assert_eq!(dev_file(&sys, "battery_limiter"), "0\n");
    assert_eq!(dev_file(&sys, "backlight_timeout"), "0\n");
    assert_eq!(dev_file(&sys, "battery_calibration"), "0\n");
    assert_eq!(
        std::fs::read_to_string(sys.join("sys/firmware/acpi/platform_profile")).expect("p"),
        "balanced\n"
    );

    // Autorizado: cada método grava no arquivo certo — com o
    // hardware falso lento (500 ms por gravação) acontecendo junto.
    auth.store(true, Ordering::SeqCst);
    call(&client, "SetBatteryLimit", &true)
        .await
        .expect("limite");
    assert_eq!(dev_file(&sys, "battery_limiter"), "1\n");
    call(&client, "SetKeyboardTimeout", &true)
        .await
        .expect("teclado");
    assert_eq!(dev_file(&sys, "backlight_timeout"), "1\n");
    call(&client, "SetPowerProfile", &"quiet")
        .await
        .expect("perfil");
    assert_eq!(
        std::fs::read_to_string(sys.join("sys/firmware/acpi/platform_profile")).expect("p"),
        "quiet\n"
    );
    // usb_charging: nível fora do permitido é recusado sem gravar —
    // nem no hardware nem no estado guardado.
    assert!(call(&client, "SetUsbCharging", &15i64).await.is_err());
    assert_eq!(dev_file(&sys, "usb_charging"), "-1\n");
    let stfile = std::fs::read_to_string(stated.join("state.toml")).unwrap_or_default();
    assert!(
        !stfile.contains("usb_charging"),
        "valor recusado foi guardado: {stfile}"
    );
    call(&client, "SetUsbCharging", &10i64).await.expect("usb");
    assert_eq!(dev_file(&sys, "usb_charging"), "10\n");
    let stfile = std::fs::read_to_string(stated.join("state.toml")).unwrap_or_default();
    assert!(
        stfile.contains("usb_charging = 10"),
        "valor confirmado não foi guardado: {stfile}"
    );
    // Perfil fora da lista também é recusado antes de gravar.
    assert!(call(&client, "SetPowerProfile", &"turbo-x").await.is_err());
    assert_eq!(
        std::fs::read_to_string(sys.join("sys/firmware/acpi/platform_profile")).expect("p"),
        "quiet\n"
    );

    // Calibração pelo barramento: inicia, trava o limite, para com 0.
    call(&client, "StartCalibration", &())
        .await
        .expect("inicia");
    assert_eq!(dev_file(&sys, "battery_calibration"), "1\n");
    assert!(
        call(&client, "SetBatteryLimit", &false).await.is_err(),
        "limite passou durante a calibração"
    );
    call(&client, "StopCalibration", &()).await.expect("para");
    assert_eq!(dev_file(&sys, "battery_calibration"), "0\n");

    // Hardware lento: durante toda a sequência de gravações de 500 ms
    // o ciclo das ventoinhas e o WATCHDOG continuaram saindo. Prova
    // do ciclo: um preset novo vira fan_speed em ~1 ciclo, mesmo logo
    // depois de gravações lentas.
    client
        .call_method(
            Some(nc_core::BUS_NAME),
            nc_core::OBJECT_PATH,
            Some("org.nitrocontrol.Daemon1"),
            "SetPreset",
            &"maximo",
        )
        .await
        .expect("preset");
    let gravou = until(10_000, || fan_speed(&sys) == "100,100\n").await;
    assert!(gravou, "ciclo das ventoinhas travou com hw lento");
    // WATCHDOG=1 por ciclo terminado — o coletor rodou o teste inteiro.
    until(10_000, || wd_ts.lock().expect("wd").len() >= 4).await;
    let watchdog = wd_ts.lock().expect("wd").len();
    eprintln!("item15: watchdogs recebidos: {watchdog}");
    assert!(watchdog >= 4, "watchdog parou com hw lento: {watchdog}");
}

/// Item 18: opções no barramento. `GetOptions` devolve os valores de
/// fábrica (as três ligadas); `SetOptions` negado pelo polkit NÃO muda
/// nada — nem a resposta do `GetOptions` nem o `state.toml`; autorizado,
/// grava e o arquivo recebe os campos. `SetOptions` não passa pela
/// guarda do DAMX (não toca em `/sys`) — mas o polkit manda igual.
#[tokio::test(flavor = "current_thread")]
async fn item18_opcoes_no_barramento() {
    let mut limpeza = Limpeza::new();
    let Some(addr) = private_bus(&mut limpeza) else {
        eprintln!("item18: dbus-daemon ausente; teste não rodou");
        return;
    };
    let sys = tmpdir("sys-m6");
    let stated = tmpdir("state-m6");
    limpeza.1.push(sys.clone());
    limpeza.1.push(stated.clone());
    fake_sysfs(&sys);
    fake_sysfs_m4(&sys);

    let daemon = Command::new(env!("CARGO_BIN_EXE_nitro-controld"))
        .args([
            "--test-bus",
            &addr,
            "--sysfs-root",
            sys.to_str().expect("utf8"),
            "--state-dir",
            stated.to_str().expect("utf8"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("sobe o serviço");
    limpeza.0.push(daemon);

    let client = zbus::connection::Builder::address(&*addr)
        .build()
        .await
        .expect("cliente");
    let auth = Arc::new(AtomicBool::new(false));
    let _polkit = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.PolicyKit1")
        .serve_at(
            "/org/freedesktop/PolicyKit1/Authority",
            FakePolkit { ok: auth.clone() },
        )
        .build()
        .await
        .expect("polkit");

    async fn call(
        client: &zbus::Connection,
        metodo: &str,
        args: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    ) -> zbus::Result<zbus::Message> {
        client
            .call_method(
                Some(nc_core::BUS_NAME),
                nc_core::OBJECT_PATH,
                Some("org.nitrocontrol.Daemon1"),
                metodo,
                args,
            )
            .await
    }
    async fn get_options(client: &zbus::Connection) -> zbus::Result<nc_core::BehaviorOptions> {
        let msg = call(client, "GetOptions", &()).await?;
        msg.body()
            .deserialize::<nc_core::BehaviorOptions>()
            .map_err(|e| zbus::Error::Failure(e.to_string()))
    }

    // Sobe e responde GetOptions com os valores de fábrica.
    let mut opt = None;
    let fim = Instant::now() + Duration::from_secs(10);
    while Instant::now() < fim && opt.is_none() {
        opt = get_options(&client).await.ok();
        if opt.is_none() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    let opt = opt.expect("GetOptions não respondeu em 10 s");
    assert!(
        opt.apply_preset_on_boot && opt.show_in_tray && opt.nitro_key,
        "fábrica tinha que vir com as três ligadas: {opt:?}"
    );

    // Polkit negando: SetOptions erra e NADA muda.
    let nova = nc_core::BehaviorOptions {
        apply_preset_on_boot: false,
        show_in_tray: false,
        nitro_key: false,
    };
    assert!(
        call(&client, "SetOptions", &nova).await.is_err(),
        "SetOptions passou sem autorização"
    );
    let opt = get_options(&client).await.expect("GetOptions");
    assert!(
        opt.apply_preset_on_boot && opt.show_in_tray && opt.nitro_key,
        "pedido negado mudou as opções: {opt:?}"
    );
    let stfile = std::fs::read_to_string(stated.join("state.toml")).unwrap_or_default();
    assert!(
        !stfile.contains("nitro_key = false"),
        "pedido negado gravou no state.toml: {stfile}"
    );

    // Autorizado: grava e o arquivo recebe as escolhas.
    auth.store(true, Ordering::SeqCst);
    call(&client, "SetOptions", &nova)
        .await
        .expect("SetOptions autorizado");
    let opt = get_options(&client).await.expect("GetOptions");
    assert_eq!(opt, nova, "GetOptions não refletiu a gravação");
    let gravou = until(3_000, || {
        std::fs::read_to_string(stated.join("state.toml"))
            .unwrap_or_default()
            .contains("nitro_key = false")
    })
    .await;
    assert!(gravou, "SetOptions não persistiu no state.toml");
}
