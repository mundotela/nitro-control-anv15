//! Item 19: a bandeja de verdade num `dbus-daemon` privado. O daemon
//! real sobe via `--test-bus` (polkit e logind falsos servidos aqui);
//! um `StatusNotifierWatcher` falso aceita o registro do ícone — o
//! menu é lido e clicado pelo protocolo `com.canonical.dbusmenu`,
//! como o painel faria. A tecla é disparada pelo `TestNitroKey` (só
//! existe no modo de teste) e a "janela" é um serviço falso dono do
//! nome `org.nitrocontrol.Window1`. Prova:
//!
//! - menu com temperaturas e presets; a marca só muda DEPOIS da
//!   confirmação do serviço; pedido recusado não marca;
//! - preset criado e apagado aparece/some do menu;
//! - serviço que para e volta: "Serviço parado" + presets travados,
//!   depois a bandeja se recupera sozinha;
//! - segunda bandeja sai sem erro;
//! - tecla abre, fecha e não abre duas; bandeja que cai não derruba
//!   a janela; nada de processo zumbi;
//! - desligar "Mostrar na bandeja" grava a cópia `Hidden=true` no
//!   autostart falso e não apaga arquivo que não é nosso.
//!
//! Sem `dbus-daemon` na máquina o teste avisa e passa.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use zbus::zvariant::Variant;
use zbus::{OwnedFd, OwnedVariant};

// ---------- fakes de barramento ----------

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

/// O painel falso: aceita o registro do ícone e diz que tem área de
/// ícones (`IsStatusNotifierHostRegistered = true`).
struct FakeWatcher;

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl FakeWatcher {
    async fn register_status_notifier_item(&self, _service: &str) {}
    async fn register_status_notifier_host(&self, _service: &str) {}

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }
}

/// A janela falsa: só registra quantas vezes `Close`/`Show` vieram.
struct FakeWindow {
    closes: Arc<AtomicU32>,
    shows: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.nitrocontrol.Window1")]
impl FakeWindow {
    async fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }
    async fn show(&self) {
        self.shows.fetch_add(1, Ordering::SeqCst);
    }
}

// ---------- infra ----------

struct Limpeza(Vec<Child>, Vec<PathBuf>);

impl Limpeza {
    fn new() -> Self {
        Self(Vec::new(), Vec::new())
    }

    /// Mata e recolhe o filho de pid `pid` tirando-o da lista.
    fn reap(&mut self, pid: u32) {
        if let Some(pos) = self.0.iter().position(|c| c.id() == pid) {
            let mut c = self.0.remove(pos);
            let _ = c.kill();
            let _ = c.wait();
        }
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
        "nc-tray-{nome}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("tmpdir");
    dir
}

fn fake_sysfs(dir: &Path) {
    // O mesmo layout do teste do daemon (nc_hw::NITRO_SENSE_REL),
    // copiado — este pacote não depende do nc-hw.
    let ns = dir.join("sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense");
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

/// O binário do daemon — o teste é de outro pacote e não ganha
/// `CARGO_BIN_EXE_nitro-controld`; procuramos ao lado do agente.
fn daemon_bin() -> PathBuf {
    let agente = PathBuf::from(env!("CARGO_BIN_EXE_nitro-control-agent"));
    agente.with_file_name("nitro-controld")
}

/// Sobe o daemon real no barramento privado. Devolve o pid.
fn spawn_daemon(limpeza: &mut Limpeza, addr: &str, sys: &Path, stated: &Path) -> u32 {
    let c = Command::new(daemon_bin())
        .args([
            "--test-bus",
            addr,
            "--sysfs-root",
            sys.to_str().expect("utf8"),
            "--state-dir",
            stated.to_str().expect("utf8"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("sobe o serviço");
    let pid = c.id();
    limpeza.0.push(c);
    pid
}

/// Sobe a bandeja no barramento privado (`DBUS_SESSION_BUS_ADDRESS`
/// engana tanto o `zbus::Connection::session` quanto o ksni).
/// `NC_MARK` é lido pela janela falsa (`--gui-bin`). Devolve o pid.
fn spawn_agent(limpeza: &mut Limpeza, addr: &str, args: &[String], mark: &Path) -> u32 {
    // Log fora da pasta limpa — sobrevive ao fim do teste para depuração.
    let log = std::fs::File::create(format!("/tmp/nc-agent-item19-{}.log", std::process::id()))
        .expect("log do agente");
    let c = Command::new(env!("CARGO_BIN_EXE_nitro-control-agent"))
        .env("DBUS_SESSION_BUS_ADDRESS", addr)
        .env("NC_MARK", mark)
        .args(args)
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("sobe a bandeja");
    let pid = c.id();
    limpeza.0.push(c);
    pid
}

/// Espera até `ms` ms por `cond()` (síncrona — arquivo/processo).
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

// ---------- dbusmenu ----------

type Node = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

/// Um item do menu visto de fora: id, rótulo, habilitado, toggle
/// (-1 = sem marca, 0 = desmarcado, 1 = marcado).
#[derive(Debug)]
struct Item {
    id: i32,
    label: String,
    enabled: bool,
    toggle: i32,
}

fn walk(node: &Node, out: &mut Vec<Item>) {
    for ch in &node.2 {
        let Ok(c) = Node::try_from(ch.try_clone().expect("clone de item")) else {
            continue;
        };
        let item = Item {
            id: c.0,
            label: c
                .1
                .get("label")
                .and_then(|v| <&str>::try_from(v).ok().map(str::to_string))
                .unwrap_or_default(),
            enabled: c
                .1
                .get("enabled")
                .and_then(|v| bool::try_from(v.try_clone().unwrap_or_else(|_| 1u8.into())).ok())
                .unwrap_or(true),
            toggle: c
                .1
                .get("toggle-state")
                .and_then(|v| i32::try_from(v.try_clone().unwrap_or_else(|_| (-1i32).into())).ok())
                .unwrap_or(-1),
        };
        out.push(item);
        walk(&c, out);
    }
}

/// Lê o menu inteiro pelo protocolo do painel.
async fn menu_items(conn: &zbus::Connection, sni: &str) -> Vec<Item> {
    let msg = conn
        .call_method(
            Some(sni),
            "/MenuBar",
            Some("com.canonical.dbusmenu"),
            "GetLayout",
            &(0i32, -1i32, Vec::<String>::new()),
        )
        .await
        .expect("GetLayout");
    let (_rev, root): (u32, Node) = msg.body().deserialize().expect("layout");
    let mut items = Vec::new();
    walk(&root, &mut items);
    items
}

/// Clique num item do menu, como o painel faz.
async fn menu_click(conn: &zbus::Connection, sni: &str, id: i32) {
    conn.call_method(
        Some(sni),
        "/MenuBar",
        Some("com.canonical.dbusmenu"),
        "Event",
        &(id, "clicked", Variant::from(0u32), 0u32),
    )
    .await
    .expect("Event clicked");
}

/// Nome `org.kde.StatusNotifierItem-*` que a bandeja pegou.
async fn sni_name(conn: &zbus::Connection) -> Option<String> {
    let fdo = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    let nomes: Vec<zbus::names::OwnedBusName> = fdo.list_names().await.ok()?;
    nomes
        .into_iter()
        .map(|n| n.to_string())
        .find(|n| n.starts_with("org.kde.StatusNotifierItem-"))
}

fn labels(items: &[Item]) -> Vec<String> {
    items.iter().map(|i| i.label.clone()).collect()
}

/// O processo saiu? Filho sem `wait` fica zumbi — '/proc' continua,
/// então a prova é o estado 'Z' no stat (ou o sumiço do /proc).
fn processo_morto(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s
            .rsplit(')')
            .next()
            .map(|rest| rest.split_whitespace().next() == Some("Z"))
            .unwrap_or(true),
        Err(_) => true,
    }
}

// ---------- o teste ----------

#[tokio::test(flavor = "current_thread")]
async fn item19_bandeja_no_barramento_privado() {
    let mut limpeza = Limpeza::new();
    let Some(addr) = private_bus(&mut limpeza) else {
        eprintln!("item19: dbus-daemon ausente; teste não rodou");
        return;
    };

    // Conexão do teste + serviços falsos no barramento privado.
    let test = zbus::connection::Builder::address(&*addr)
        .build()
        .await
        .expect("conn do teste");
    let auth = Arc::new(AtomicBool::new(true));
    let _polkit = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.PolicyKit1")
        .serve_at(
            "/org/freedesktop/PolicyKit1/Authority",
            FakePolkit { ok: auth.clone() },
        )
        .build()
        .await
        .expect("polkit");
    let _login1 = zbus::connection::Builder::address(&*addr)
        .name("org.freedesktop.login1")
        .serve_at("/org/freedesktop/login1", FakeLogin1)
        .build()
        .await
        .expect("login1");
    let _watcher = zbus::connection::Builder::address(&*addr)
        .name("org.kde.StatusNotifierWatcher")
        .serve_at("/StatusNotifierWatcher", FakeWatcher)
        .build()
        .await
        .expect("watcher");

    // Hardware falso + serviço real.
    let sys = tmpdir("sys");
    let stated = tmpdir("state");
    limpeza.1.push(sys.clone());
    limpeza.1.push(stated.clone());
    fake_sysfs(&sys);
    let mut daemon_pid = spawn_daemon(&mut limpeza, &addr, &sys, &stated);

    // Autostart falso + janela falsa (um script que deixa marca e fica).
    let auto_src_dir = tmpdir("auto-src");
    let auto_dir = tmpdir("auto-dir");
    let scripts = tmpdir("scripts");
    limpeza.1.push(auto_src_dir.clone());
    limpeza.1.push(auto_dir.clone());
    limpeza.1.push(scripts.clone());
    let auto_src = auto_src_dir.join(nc_core::AGENT_AUTOSTART_FILE);
    std::fs::write(
        &auto_src,
        "[Desktop Entry]\nType=Application\nName=Nitro Control (bandeja)\nExec=nitro-control-agent\n",
    )
    .expect("autostart fonte");
    // Um arquivo estranho na mesma pasta — não pode ser tocado.
    std::fs::write(auto_dir.join("de-outro-app.desktop"), "[Desktop Entry]\n").expect("estranho");
    let marker = scripts.join("janelas.txt");
    let fake_gui = scripts.join("fake-gui.sh");
    // A janela falsa anota o próprio pid (depois do exec o cmdline
    // vira "sleep 300" e o pgrep por nome não a acharia).
    std::fs::write(
        &fake_gui,
        "#!/bin/sh\necho x >> \"$NC_MARK\"\necho $$ >> \"$NC_MARK.pids\"\nexec sleep 300\n",
    )
    .expect("fake gui");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_gui, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let agent_args = |src: &Path, dir: &Path, gui: &Path| -> Vec<String> {
        vec![
            "--session-bus".into(),
            "--autostart-src".into(),
            src.to_string_lossy().into_owned(),
            "--autostart-dir".into(),
            dir.to_string_lossy().into_owned(),
            "--gui-bin".into(),
            gui.to_string_lossy().into_owned(),
        ]
    };

    // Sobe a bandeja e espera o ícone registrar.
    let agent_pid = spawn_agent(
        &mut limpeza,
        &addr,
        &agent_args(&auto_src, &auto_dir, &fake_gui),
        &marker,
    );
    let achou = until(15_000, || false).await; // placeholder — veja abaixo
    let _ = achou;
    let sni = {
        let fim = Instant::now() + Duration::from_secs(15);
        let mut achado = None;
        while Instant::now() < fim && achado.is_none() {
            achado = sni_name(&test).await;
            if achado.is_none() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        achado.expect("a bandeja não registrou um StatusNotifierItem")
    };

    // --- Menu com temperaturas e presets ---
    let ok = {
        let fim = Instant::now() + Duration::from_secs(10);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = labels(&menu_items(&test, &sni).await)
                .iter()
                .any(|l| l.contains("CPU 50 °C"));
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "linha de temperatura não apareceu no menu");
    let it = menu_items(&test, &sni).await;
    let ls = labels(&it);
    for p in ["Automático", "Silencioso", "Jogo", "Máximo"] {
        assert!(ls.iter().any(|l| l == p), "preset {p} ausente: {ls:?}");
    }
    assert!(ls.iter().any(|l| l == "Abrir Nitro Control"));
    // O ativo de fábrica (Automático) vem marcado.
    let ativo = it.iter().find(|i| i.label == "Automático").expect("auto");
    assert_eq!(ativo.toggle, 1, "preset ativo sem a marca");

    // --- Pedido confirmado: a marca muda depois do serviço ---
    let jogo = it.iter().find(|i| i.label == "Jogo").expect("jogo");
    menu_click(&test, &sni, jogo.id).await;
    let ok = {
        let fim = Instant::now() + Duration::from_secs(5);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = menu_items(&test, &sni)
                .await
                .iter()
                .any(|i| i.label == "Jogo" && i.toggle == 1);
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "marca não mudou depois da confirmação");
    let it = menu_items(&test, &sni).await;
    assert_eq!(
        it.iter().find(|i| i.label == "Automático").unwrap().toggle,
        0,
        "Automático continuou marcado"
    );

    // --- Pedido recusado: a marca NÃO muda ---
    auth.store(false, Ordering::SeqCst);
    let max = it.iter().find(|i| i.label == "Máximo").expect("max");
    menu_click(&test, &sni, max.id).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let it = menu_items(&test, &sni).await;
    assert_eq!(
        it.iter().find(|i| i.label == "Máximo").unwrap().toggle,
        0,
        "pedido recusado marcou o preset"
    );
    assert_eq!(
        it.iter().find(|i| i.label == "Jogo").unwrap().toggle,
        1,
        "marca anterior se perdeu"
    );
    auth.store(true, Ordering::SeqCst);

    // --- Preset criado e apagado aparece/some do menu ---
    let par = nc_core::fans::FanPair {
        cpu: nc_core::fans::FanSpec::fixed(50),
        gpu: nc_core::fans::FanSpec::fixed(50),
    };
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "SavePreset",
        &("Noite", par.clone()),
    )
    .await
    .expect("SavePreset");
    let ok = {
        let fim = Instant::now() + Duration::from_secs(5);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = labels(&menu_items(&test, &sni).await)
                .iter()
                .any(|l| l == "Noite");
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "preset criado não apareceu no menu");
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "DeletePreset",
        &"custom:noite",
    )
    .await
    .expect("DeletePreset");
    let ok = {
        let fim = Instant::now() + Duration::from_secs(5);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = !labels(&menu_items(&test, &sni).await)
                .iter()
                .any(|l| l == "Noite");
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "preset apagado continuou no menu");

    // --- Serviço que para e volta ---
    limpeza.reap(daemon_pid);
    let ok = {
        let fim = Instant::now() + Duration::from_secs(10);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = menu_items(&test, &sni)
                .await
                .first()
                .map(|i| i.label.contains("Serviço parado"))
                == Some(true);
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "menu não mostrou 'Serviço parado'");
    let it = menu_items(&test, &sni).await;
    assert!(
        !it.iter()
            .find(|i| i.label == "Automático")
            .expect("auto")
            .enabled,
        "preset seguiu clicável sem serviço"
    );

    daemon_pid = spawn_daemon(&mut limpeza, &addr, &sys, &stated);
    let ok = {
        let fim = Instant::now() + Duration::from_secs(10);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = menu_items(&test, &sni).await.iter().any(|i| {
                (i.label == "Automático" || i.label == "Jogo") && i.enabled && i.toggle == 1
            });
            if !v {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        v
    };
    assert!(ok, "bandeja não se recuperou com o serviço de volta");

    // --- Segunda bandeja sai sem erro ---
    let segundo_pid = spawn_agent(
        &mut limpeza,
        &addr,
        &agent_args(&auto_src, &auto_dir, &fake_gui),
        &marker,
    );
    // Filho do teste sem wait fica zumbi em /proc — o estado 'Z' é a
    // prova de que ele SAIU (o /proc/pid continua existindo).
    let saiu = until(5_000, || processo_morto(segundo_pid)).await;
    assert!(saiu, "segunda bandeja não encerrou sozinha");
    limpeza.reap(segundo_pid);

    // --- Tecla: abre, não abre duas, fecha, reabre ---
    // Sem janela: a tecla abre o processo (a marca aparece).
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "TestNitroKey",
        &(),
    )
    .await
    .expect("TestNitroKey");
    let abriu = until(5_000, || {
        std::fs::read_to_string(&marker)
            .map(|m| m.lines().count() == 1)
            .unwrap_or(false)
    })
    .await;
    assert!(abriu, "a tecla não abriu a janela");

    // A "janela" existe (dono do nome) → a tecla chama Close, sem
    // abrir outra.
    let closes = Arc::new(AtomicU32::new(0));
    let shows = Arc::new(AtomicU32::new(0));
    let janela = zbus::connection::Builder::address(&*addr)
        .name(nc_core::WINDOW_BUS_NAME)
        .serve_at(
            nc_core::WINDOW_PATH,
            FakeWindow {
                closes: closes.clone(),
                shows: shows.clone(),
            },
        )
        .build()
        .await
        .expect("janela falsa");
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "TestNitroKey",
        &(),
    )
    .await
    .expect("TestNitroKey 2");
    let fechou = until(5_000, || closes.load(Ordering::SeqCst) == 1).await;
    assert!(fechou, "a tecla não chamou Close na janela aberta");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        std::fs::read_to_string(&marker)
            .map(|m| m.lines().count())
            .unwrap_or(0),
        1,
        "a tecla abriu uma SEGUNDA janela com a primeira aberta"
    );

    // Janela fechada (o nome sai do barramento) → a tecla abre de novo.
    drop(janela);
    tokio::time::sleep(Duration::from_millis(300)).await;
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "TestNitroKey",
        &(),
    )
    .await
    .expect("TestNitroKey 3");
    let reabriu = until(5_000, || {
        std::fs::read_to_string(&marker)
            .map(|m| m.lines().count() == 2)
            .unwrap_or(false)
    })
    .await;
    assert!(reabriu, "a tecla não reabriu depois do fechamento");

    // --- Sem zumbi: o setsid -f do filho é recolhido na hora ---
    let filhos = Command::new("ps")
        .args(["--ppid", &agent_pid.to_string(), "-o", "stat="])
        .output()
        .expect("ps");
    let stats = String::from_utf8_lossy(&filhos.stdout).to_string();
    assert!(
        !stats.contains('Z'),
        "a bandeja deixou processo zumbi: {stats:?}"
    );

    // --- Bandeja que cai não derruba a janela ---
    let sleeps: Vec<u32> = std::fs::read_to_string(format!("{}.pids", marker.display()))
        .expect("pids das janelas falsas")
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    assert!(!sleeps.is_empty(), "janela falsa não está rodando");
    // Mata a bandeja com preconceito.
    limpeza.reap(agent_pid);
    tokio::time::sleep(Duration::from_millis(500)).await;
    for pid in &sleeps {
        assert!(
            Path::new(&format!("/proc/{pid}")).exists(),
            "a janela {pid} morreu com a bandeja"
        );
    }
    // Limpeza das janelas falsas (elas não são filhas da limpeza).
    for pid in sleeps {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }

    // --- Autostart: desligar grava a cópia Hidden e só ela ---
    let agent2_pid = spawn_agent(
        &mut limpeza,
        &addr,
        &agent_args(&auto_src, &auto_dir, &fake_gui),
        &marker,
    );
    let _ = daemon_pid;
    // Espera a bandeja pegar o nome Agent1 antes de desligar.
    let fdo = zbus::fdo::DBusProxy::new(&test).await.expect("fdo");
    let subiu = {
        let fim = Instant::now() + Duration::from_secs(10);
        let mut v = false;
        while Instant::now() < fim && !v {
            v = fdo
                .name_has_owner(nc_core::AGENT_BUS_NAME.try_into().expect("nome"))
                .await
                .unwrap_or(false);
            if !v {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        v
    };
    assert!(subiu, "segunda bandeja não pegou o nome Agent1");
    test.call_method(
        Some(nc_core::BUS_NAME),
        nc_core::OBJECT_PATH,
        Some("org.nitrocontrol.Daemon1"),
        "SetOptions",
        &nc_core::BehaviorOptions {
            apply_preset_on_boot: true,
            show_in_tray: false,
            nitro_key: true,
        },
    )
    .await
    .expect("SetOptions");
    let saiu = until(5_000, || processo_morto(agent2_pid)).await;
    assert!(saiu, "bandeja não encerrou ao desligar a opção");
    limpeza.reap(agent2_pid);
    let copia = auto_dir.join(nc_core::AGENT_AUTOSTART_FILE);
    let conteudo = std::fs::read_to_string(&copia).expect("cópia Hidden ausente");
    assert!(conteudo.contains("Hidden=true"), "cópia sem Hidden=true");

    // --- Opção já desligada: a bandeja sai ao iniciar, e um arquivo
    // no nosso lugar que não é nosso fica como está ---
    let alheio = "[Desktop Entry]\nName=Do usuário\n";
    std::fs::write(&copia, alheio).expect("arquivo alheio");
    let agent3_pid = spawn_agent(
        &mut limpeza,
        &addr,
        &agent_args(&auto_src, &auto_dir, &fake_gui),
        &marker,
    );
    let saiu = until(5_000, || processo_morto(agent3_pid)).await;
    assert!(saiu, "bandeja subiu com a opção desligada");
    limpeza.reap(agent3_pid);
    assert_eq!(std::fs::read_to_string(&copia).expect("lê"), alheio);

    // Arquivo de outro app na mesma pasta continua intacto.
    assert!(
        auto_dir.join("de-outro-app.desktop").exists(),
        "arquivo de outro app sumiu"
    );
}
