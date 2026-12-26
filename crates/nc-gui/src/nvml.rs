//! Leituras da NVIDIA via NVML, em thread própria — acordar ou
//! consultar a placa pode demorar, e CPU/memória/disco não esperam.
//!
//! Regras de `ARQUITETURA.md` "Placa NVIDIA dormindo":
//! - antes de abrir e antes de consultar, `runtime_status` — só
//!   `active` libera; `suspended` mostra "Em repouso";
//!   `suspending`/`resuming` mantêm o estado até a próxima leitura;
//!   ausente ou outro valor é "Indisponível".
//! - NVML só aberta com a janela visível e nas telas Visão geral e
//!   Placa de vídeo; nos outros casos o objeto é solto (fecha).
//! - A NVML fica atrás da trait `GpuApi`: a regra de abrir/fechar é
//!   provada com uma falsa nos testes, sem a placa.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use nc_hw::SysfsHw;
use nvml_wrapper::enum_wrappers::device::Clock;
use nvml_wrapper::enums::device::UsedGpuMemory;

use crate::local::WorkerCtl;
use crate::state::{GpuProc, GpuProcType, GpuState, Nvidia, Screen};

const TICK: Duration = Duration::from_secs(1);
/// Processos da placa: 2 s e só na tela Placa de vídeo.
const PROCS_TICK: Duration = Duration::from_secs(2);
/// Falha ao abrir a NVML: as primeiras tentativas vêm logo, porque a
/// falha passageira é a mais comum; depois, de 10 em 10 s, para não
/// martelar `Nvml::init` quando o driver não está lá.
const OPEN_RETRY_FAST: Duration = Duration::from_secs(2);
const OPEN_RETRY: Duration = Duration::from_secs(10);
const FAST_TRIES: u32 = 3;
/// Passo da espera entre batidas: trocar de tela é notado nesse prazo.
const WAKE_STEP: Duration = Duration::from_millis(100);

/// A NVML atrás de uma trait. Cada campo falha sozinho: um erro em
/// potência não apaga o uso nem a VRAM.
pub trait GpuApi: Send {
    fn name(&self) -> Result<String, String>;
    fn driver(&self) -> Result<String, String>;
    /// `utilization_rates().gpu` — porcentagem de uso da GPU.
    fn usage_pct(&self) -> Result<f32, String>;
    /// `utilization_rates().memory` — tempo em que a memória foi lida
    /// ou gravada; não se calcula pela VRAM ocupada.
    fn mem_activity_pct(&self) -> Result<f32, String>;
    /// `memory_info()`: (usada, total) em bytes.
    fn vram(&self) -> Result<(u64, u64), String>;
    /// `clock_info(SM, Memory)` em MHz.
    fn clocks(&self) -> Result<(u32, u32), String>;
    /// `power_usage()` em miliwatts.
    fn power_mw(&self) -> Result<u32, String>;
    /// Limite vigente, ou o de fábrica se o vigente não vier.
    fn power_limit_mw(&self) -> Result<u32, String>;
    /// (PID, VRAM ou `None` = placa não informa) por lista.
    fn graphics_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String>;
    fn compute_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String>;
}

struct RealNvml(nvml_wrapper::Nvml);

impl RealNvml {
    fn dev(&self) -> Result<nvml_wrapper::Device<'_>, String> {
        self.0.device_by_index(0).map_err(|e| e.to_string())
    }
}

impl GpuApi for RealNvml {
    fn name(&self) -> Result<String, String> {
        self.dev()?.name().map_err(|e| e.to_string())
    }
    fn driver(&self) -> Result<String, String> {
        self.0.sys_driver_version().map_err(|e| e.to_string())
    }
    fn usage_pct(&self) -> Result<f32, String> {
        self.dev()?
            .utilization_rates()
            .map(|u| u.gpu as f32)
            .map_err(|e| e.to_string())
    }
    fn mem_activity_pct(&self) -> Result<f32, String> {
        self.dev()?
            .utilization_rates()
            .map(|u| u.memory as f32)
            .map_err(|e| e.to_string())
    }
    fn vram(&self) -> Result<(u64, u64), String> {
        self.dev()?
            .memory_info()
            .map(|m| (m.used, m.total))
            .map_err(|e| e.to_string())
    }
    fn clocks(&self) -> Result<(u32, u32), String> {
        let d = self.dev()?;
        let g = d.clock_info(Clock::SM).map_err(|e| e.to_string())?;
        let m = d.clock_info(Clock::Memory).map_err(|e| e.to_string())?;
        Ok((g, m))
    }
    fn power_mw(&self) -> Result<u32, String> {
        self.dev()?.power_usage().map_err(|e| e.to_string())
    }
    fn power_limit_mw(&self) -> Result<u32, String> {
        let d = self.dev()?;
        d.power_management_limit()
            .or_else(|_| d.power_management_limit_default())
            .map_err(|e| e.to_string())
    }
    fn graphics_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String> {
        self.dev()?
            .running_graphics_processes()
            .map(|v| {
                v.into_iter()
                    .map(|p| {
                        (
                            p.pid,
                            match p.used_gpu_memory {
                                UsedGpuMemory::Used(b) => Some(b),
                                UsedGpuMemory::Unavailable => None,
                            },
                        )
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    }
    fn compute_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String> {
        self.dev()?
            .running_compute_processes()
            .map(|v| {
                v.into_iter()
                    .map(|p| {
                        (
                            p.pid,
                            match p.used_gpu_memory {
                                UsedGpuMemory::Used(b) => Some(b),
                                UsedGpuMemory::Unavailable => None,
                            },
                        )
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    }
}

/// Estado exibido: só `active` é acordada; `suspending`/`resuming`
/// mantêm o anterior até a próxima leitura; ausente ou outro valor é
/// "Indisponível".
pub fn gpu_state(status: Option<&str>, prev: GpuState) -> GpuState {
    match status {
        Some("active") => GpuState::Awake,
        Some("suspended") => GpuState::Sleeping,
        Some("suspending") | Some("resuming") => prev,
        _ => GpuState::Unknown,
    }
}

/// Campos que sobrevivem ao sono: nome, driver e VRAM total continuam
/// se já foram lidos — "Em repouso" vale para o que muda ao acordar.
#[derive(Default)]
struct Keep {
    name: Option<String>,
    driver: Option<String>,
    vram_total: Option<u64>,
}

/// O laço da NVML separado da thread: cada `tick` recebe o
/// `runtime_status` e o controle da janela e devolve o `Nvidia` a
/// publicar — testável sem placa nem thread.
pub struct NvmlLoop<F>
where
    F: FnMut() -> Result<Box<dyn GpuApi>, String>,
{
    api: Option<Box<dyn GpuApi>>,
    open: F,
    last_try: Option<Instant>,
    /// Falhas seguidas de abertura ou de leitura completa.
    fails: u32,
    procs_at: Option<Instant>,
    /// Última lista: vale até a próxima leitura (2 s), senão a tabela
    /// piscaria "Nenhum processo" nas batidas sem leitura.
    procs: Vec<GpuProc>,
    keep: Keep,
}

impl<F> NvmlLoop<F>
where
    F: FnMut() -> Result<Box<dyn GpuApi>, String>,
{
    pub fn new(open: F) -> Self {
        Self {
            api: None,
            open,
            last_try: None,
            fails: 0,
            procs_at: None,
            procs: Vec::new(),
            keep: Keep::default(),
        }
    }

    /// A NVML está aberta? (visível só para o teste)
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.api.is_some()
    }

    /// Uma batida: lê o status, decide abrir/fechar e consulta os
    /// campos — cada um falha sozinho. `comm` resolve o nome do
    /// processo (`/proc/PID/comm`, nunca a linha de comando).
    pub fn tick(
        &mut self,
        status: Option<&str>,
        screen: Screen,
        visible: bool,
        comm: &dyn Fn(u32) -> Option<String>,
        now: Instant,
        prev_state: GpuState,
    ) -> Nvidia {
        let state = gpu_state(status, prev_state);
        // Só "active" literal libera a consulta: em "suspending" ou
        // "resuming" a tela mantém o estado anterior, mas a NVML fica
        // fechada até a próxima leitura estável.
        let query =
            status == Some("active") && visible && matches!(screen, Screen::Overview | Screen::Gpu);
        if !query {
            // Fecha: solta o objeto em vez de só parar de consultar.
            self.api = None;
            self.last_try = None;
            self.fails = 0;
            self.procs_at = None;
            self.procs = Vec::new();
            return Nvidia {
                reading: true,
                state,
                name: self.keep.name.clone(),
                driver: self.keep.driver.clone(),
                vram_total_bytes: self.keep.vram_total,
                ..Nvidia::default()
            };
        }
        if self.api.is_none()
            && self
                .last_try
                .is_none_or(|t| now.duration_since(t) >= self.retry())
        {
            // A espera só vale para abertura que falhou — sair e
            // voltar de tela reabre na hora.
            self.last_try = Some(now);
            match (self.open)() {
                Ok(api) => self.api = Some(api),
                Err(e) => self.falhou(&format!("a NVML não abriu: {e}")),
            }
        }
        let mut n = Nvidia {
            state,
            name: self.keep.name.clone(),
            driver: self.keep.driver.clone(),
            vram_total_bytes: self.keep.vram_total,
            reading: false,
            ..Nvidia::default()
        };
        let Some(api) = &self.api else {
            return n;
        };
        let usage = api.usage_pct();
        let vram = api.vram();
        if let (Err(e), Err(_)) = (&usage, &vram) {
            // Aberta, mas sem responder nada: o objeto ficou inválido
            // (driver recarregado, por exemplo). Solta e reabre depois.
            let e = format!("a NVML parou de responder: {e}");
            self.api = None;
            self.last_try = Some(now);
            self.falhou(&e);
            return n;
        }
        self.fails = 0;
        n.usage_pct = usage.ok();
        n.mem_activity_pct = api.mem_activity_pct().ok();
        if let Ok((used, total)) = vram {
            n.vram_used_bytes = Some(used);
            self.keep.vram_total = Some(total);
            n.vram_total_bytes = Some(total);
        }
        if let Ok((g, m)) = api.clocks() {
            n.gpu_clock_mhz = Some(g);
            n.mem_clock_mhz = Some(m);
        }
        n.power_mw = api.power_mw().ok();
        n.power_limit_mw = api.power_limit_mw().ok();
        if let Ok(v) = api.name() {
            self.keep.name = Some(v.clone());
            n.name = Some(v);
        }
        if let Ok(v) = api.driver() {
            self.keep.driver = Some(v.clone());
            n.driver = Some(v);
        }
        // Processos: 2 s e só na tela Placa de vídeo.
        if screen != Screen::Gpu {
            self.procs_at = None;
            self.procs = Vec::new();
        } else if self
            .procs_at
            .is_none_or(|t| now.duration_since(t) >= PROCS_TICK)
        {
            self.procs_at = Some(now);
            let g = api.graphics_pids().unwrap_or_default();
            let c = api.compute_pids().unwrap_or_default();
            self.procs = merge_processes(g, c, comm);
        }
        n.procs = self.procs.clone();
        n
    }

    fn retry(&self) -> Duration {
        if self.fails <= FAST_TRIES {
            OPEN_RETRY_FAST
        } else {
            OPEN_RETRY
        }
    }

    /// Conta a falha e registra o motivo uma vez por sequência: sem
    /// isso, "Indisponível" na tela não deixa pista nenhuma.
    fn falhou(&mut self, motivo: &str) {
        self.fails += 1;
        if self.fails == 1 {
            eprintln!("nitro-control: {motivo}");
        }
    }
}

/// Junta as duas listas por PID: o mesmo PID nas duas vira um só
/// processo "Gráfico e cálculo". A VRAM pode vir `None` (a placa não
/// informa — diferente de zero).
pub fn merge_processes(
    graphics: Vec<(u32, Option<u64>)>,
    compute: Vec<(u32, Option<u64>)>,
    comm: &dyn Fn(u32) -> Option<String>,
) -> Vec<GpuProc> {
    use std::collections::BTreeMap;
    let mut by_pid: BTreeMap<u32, (bool, bool, Option<u64>)> = BTreeMap::new();
    for (pid, v) in graphics {
        let e = by_pid.entry(pid).or_default();
        e.0 = true;
        e.2 = e.2.or(v);
    }
    for (pid, v) in compute {
        let e = by_pid.entry(pid).or_default();
        e.1 = true;
        e.2 = e.2.or(v);
    }
    let mut out: Vec<GpuProc> = by_pid
        .into_iter()
        .map(|(pid, (g, c, v))| GpuProc {
            pid,
            name: comm(pid),
            ty: match (g, c) {
                (true, true) => GpuProcType::Both,
                (false, true) => GpuProcType::Compute,
                _ => GpuProcType::Graphics,
            },
            vram_bytes: v,
        })
        .collect();
    // Maior consumidor de VRAM primeiro; sem VRAM informada vai ao fim.
    out.sort_by(|a, b| {
        b.vram_bytes
            .unwrap_or(0)
            .cmp(&a.vram_bytes.unwrap_or(0))
            .then(a.pid.cmp(&b.pid))
    });
    out
}

pub fn spawn(tx: Sender<Nvidia>, ctl: Arc<WorkerCtl>) {
    let _ = std::thread::Builder::new()
        .name("nc-nvml".into())
        .spawn(move || run(tx, ctl));
}

fn run(tx: Sender<Nvidia>, ctl: Arc<WorkerCtl>) {
    let root = PathBuf::from(std::env::var("NC_GUI_SYSFS_ROOT").unwrap_or_else(|_| "/".into()));
    let proc_root =
        PathBuf::from(std::env::var("NC_GUI_PROC_ROOT").unwrap_or_else(|_| "/proc".into()));
    let hw = SysfsHw::new(&root);
    let comm = move |pid: u32| {
        fs::read_to_string(proc_root.join(pid.to_string()).join("comm"))
            .ok()
            .map(|s| s.trim_end_matches('\n').to_string())
    };
    let mut lp = NvmlLoop::new(|| {
        nvml_wrapper::Nvml::init()
            .map(|n| Box::new(RealNvml(n)) as Box<dyn GpuApi>)
            .map_err(|e| e.to_string())
    });
    let mut state = GpuState::Unknown;
    loop {
        let status = hw.nvidia_runtime_status().ok();
        let n = lp.tick(
            status.as_deref(),
            ctl.screen(),
            ctl.visible(),
            &comm,
            Instant::now(),
            state,
        );
        state = n.state;
        let _ = tx.send(n);
        // Espera a próxima batida, mas atende na hora a troca de tela e
        // a janela que some ou volta.
        let antes = (ctl.screen(), ctl.visible());
        let t0 = Instant::now();
        while t0.elapsed() < TICK && (ctl.screen(), ctl.visible()) == antes {
            std::thread::sleep(WAKE_STEP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// NVML falsa: conta abertas e fechadas, e cada campo pode falhar.
    struct FakeNvml {
        drops: Arc<AtomicUsize>,
        fail: &'static str,
    }
    impl Drop for FakeNvml {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }
    impl GpuApi for FakeNvml {
        fn name(&self) -> Result<String, String> {
            self.ok("name", "RTX 3050".to_string())
        }
        fn driver(&self) -> Result<String, String> {
            self.ok("driver", "595.02".to_string())
        }
        fn usage_pct(&self) -> Result<f32, String> {
            if self.fail == "tudo" {
                return Err("x".into());
            }
            self.ok("usage", 42.0)
        }
        fn mem_activity_pct(&self) -> Result<f32, String> {
            self.ok("mem", 23.0)
        }
        fn vram(&self) -> Result<(u64, u64), String> {
            if self.fail == "vram" || self.fail == "tudo" {
                return Err("x".into());
            }
            Ok((1 << 30, 6 << 30))
        }
        fn clocks(&self) -> Result<(u32, u32), String> {
            if self.fail == "clocks" {
                return Err("x".into());
            }
            Ok((1_500, 7_000))
        }
        fn power_mw(&self) -> Result<u32, String> {
            if self.fail == "power" {
                return Err("x".into());
            }
            Ok(9_000)
        }
        fn power_limit_mw(&self) -> Result<u32, String> {
            Ok(95_000)
        }
        fn graphics_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String> {
            Ok(vec![(100, Some(1 << 20)), (200, None)])
        }
        fn compute_pids(&self) -> Result<Vec<(u32, Option<u64>)>, String> {
            Ok(vec![(200, Some(2 << 20)), (300, Some(3 << 20))])
        }
    }
    impl FakeNvml {
        fn ok<T: Clone>(&self, field: &str, v: T) -> Result<T, String> {
            if self.fail == field {
                Err("falhou".into())
            } else {
                Ok(v)
            }
        }
    }

    type Opener = Box<dyn FnMut() -> Result<Box<dyn GpuApi>, String>>;

    fn rig(fail: &'static str) -> (Arc<AtomicUsize>, Arc<AtomicUsize>, NvmlLoop<Opener>) {
        let opens = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let (o, d) = (opens.clone(), drops.clone());
        let open: Opener = Box::new(move || {
            o.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(FakeNvml {
                drops: d.clone(),
                fail,
            }) as Box<dyn GpuApi>)
        });
        (opens, drops, NvmlLoop::new(open))
    }

    fn comm(_pid: u32) -> Option<String> {
        Some(format!("proc{_pid}"))
    }

    #[test]
    fn nao_abre_com_placa_suspensa() {
        let (opens, drops, mut lp) = rig("");
        let t = Instant::now();
        for screen in [Screen::Overview, Screen::Gpu, Screen::Cpu, Screen::MemDisk] {
            let n = lp.tick(Some("suspended"), screen, true, &comm, t, GpuState::Unknown);
            assert_eq!(n.state, GpuState::Sleeping);
        }
        assert_eq!(opens.load(Ordering::Relaxed), 0);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        assert!(!lp.is_open());
    }

    #[test]
    fn fecha_ao_sair_da_tela_ao_minimizar_e_ao_dormir() {
        let (_opens, drops, mut lp) = rig("");
        let t = Instant::now();
        // Abre na tela certa com a placa acordada.
        let n = lp.tick(
            Some("active"),
            Screen::Gpu,
            true,
            &comm,
            t,
            GpuState::Unknown,
        );
        assert!(lp.is_open());
        assert_eq!(n.usage_pct, Some(42.0));
        // Saiu da tela → fechou.
        lp.tick(Some("active"), Screen::Cpu, true, &comm, t, GpuState::Awake);
        assert!(!lp.is_open());
        // Reabre e minimiza → fechou.
        lp.tick(Some("active"), Screen::Gpu, true, &comm, t, GpuState::Awake);
        assert!(lp.is_open());
        lp.tick(
            Some("active"),
            Screen::Gpu,
            false,
            &comm,
            t,
            GpuState::Awake,
        );
        assert!(!lp.is_open());
        // Reabre e a placa dorme → fechou.
        lp.tick(Some("active"), Screen::Gpu, true, &comm, t, GpuState::Awake);
        lp.tick(
            Some("suspended"),
            Screen::Gpu,
            true,
            &comm,
            t,
            GpuState::Awake,
        );
        assert!(!lp.is_open());
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn cada_status_e_cada_tela() {
        let (opens, _drops, mut lp) = rig("");
        let t = Instant::now();
        let comm_ref = &comm;
        let tick =
            |lp: &mut NvmlLoop<_>, status: Option<&'static str>, screen: Screen, prev: GpuState| {
                lp.tick(status, screen, true, comm_ref, t, prev)
            };
        // Estados que não abrem a NVML.
        for s in ["suspended", "suspending", "resuming", "estranho"] {
            let prev = if s == "suspending" || s == "resuming" {
                GpuState::Awake
            } else {
                GpuState::Unknown
            };
            tick(&mut lp, Some(s), Screen::Gpu, prev);
        }
        tick(&mut lp, None, Screen::Gpu, GpuState::Unknown); // arquivo ausente
        assert_eq!(opens.load(Ordering::Relaxed), 0);
        // Telas que não consultam mesmo acordada.
        for s in [Screen::Cpu, Screen::MemDisk, Screen::Battery] {
            let n = tick(&mut lp, Some("active"), s, GpuState::Unknown);
            assert_eq!(n.state, GpuState::Awake);
        }
        assert_eq!(opens.load(Ordering::Relaxed), 0);
        // Só Visão geral e Placa de vídeo consultam — e a NVML fica
        // aberta entre elas (uma abertura só).
        for s in [Screen::Overview, Screen::Gpu] {
            let n = tick(&mut lp, Some("active"), s, GpuState::Awake);
            assert_eq!(n.usage_pct, Some(42.0));
        }
        assert_eq!(opens.load(Ordering::Relaxed), 1);
        assert!(lp.is_open());
    }

    #[test]
    fn transicoes_mantem_o_estado_anterior() {
        assert_eq!(
            gpu_state(Some("suspending"), GpuState::Awake),
            GpuState::Awake
        );
        assert_eq!(
            gpu_state(Some("resuming"), GpuState::Sleeping),
            GpuState::Sleeping
        );
        assert_eq!(gpu_state(None, GpuState::Awake), GpuState::Unknown);
        assert_eq!(gpu_state(Some("lixo"), GpuState::Awake), GpuState::Unknown);
    }

    #[test]
    fn erro_num_campo_nao_apaga_os_outros() {
        let (_o, _d, mut lp) = rig("power");
        let t = Instant::now();
        let n = lp.tick(Some("active"), Screen::Gpu, true, &comm, t, GpuState::Awake);
        assert_eq!(n.power_mw, None);
        assert_eq!(n.usage_pct, Some(42.0));
        assert_eq!(n.vram_used_bytes, Some(1 << 30));
        assert_eq!(n.name.as_deref(), Some("RTX 3050"));
    }

    #[test]
    fn nome_driver_e_vram_total_sobrevivem_ao_sono() {
        let (_o, _d, mut lp) = rig("");
        let t = Instant::now();
        lp.tick(
            Some("active"),
            Screen::Gpu,
            true,
            &comm,
            t,
            GpuState::Unknown,
        );
        let n = lp.tick(
            Some("suspended"),
            Screen::Gpu,
            true,
            &comm,
            t,
            GpuState::Awake,
        );
        assert_eq!(n.state, GpuState::Sleeping);
        assert_eq!(n.name.as_deref(), Some("RTX 3050"));
        assert_eq!(n.driver.as_deref(), Some("595.02"));
        assert_eq!(n.vram_total_bytes, Some(6 << 30));
        assert_eq!(n.vram_used_bytes, None);
        assert_eq!(n.usage_pct, None);
    }

    #[test]
    fn processos_juntam_as_listas_por_pid() {
        let g = vec![(100, Some(1 << 20)), (200, None)];
        let c = vec![(200, Some(2 << 20)), (300, Some(3 << 20))];
        let v = merge_processes(g, c, &comm);
        assert_eq!(v.len(), 3);
        // 300 tem mais VRAM, vem primeiro.
        assert_eq!(v[0].pid, 300);
        assert_eq!(v[0].ty, GpuProcType::Compute);
        // 200 estava nas duas listas: um processo só; a VRAM vem da
        // lista que informou (a de gráficos disse "não disponível").
        let p200 = v.iter().find(|p| p.pid == 200).unwrap();
        assert_eq!(p200.ty, GpuProcType::Both);
        assert_eq!(p200.vram_bytes, Some(2 << 20));
        assert_eq!(p200.name.as_deref(), Some("proc200"));
        assert_eq!(v[2].pid, 100);
    }

    #[test]
    fn processos_ficam_entre_as_leituras() {
        let (_o, _d, mut lp) = rig("");
        let t = Instant::now();
        let mut n = Vec::new();
        for s in 0..5 {
            let now = t + Duration::from_secs(s);
            n.push(
                lp.tick(
                    Some("active"),
                    Screen::Gpu,
                    true,
                    &comm,
                    now,
                    GpuState::Awake,
                )
                .procs
                .len(),
            );
        }
        // Lida a cada 2 s, mostrada em todas as batidas.
        assert_eq!(n, vec![3; 5]);
        let v = lp.tick(
            Some("active"),
            Screen::Overview,
            true,
            &comm,
            t,
            GpuState::Awake,
        );
        assert!(v.procs.is_empty());
    }

    #[test]
    fn abertura_que_falha_tenta_logo_e_depois_espacada() {
        let tries = Arc::new(AtomicUsize::new(0));
        let c = tries.clone();
        let mut lp = NvmlLoop::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
            Err::<Box<dyn GpuApi>, _>("x".to_string())
        });
        let t = Instant::now();
        let mut at = Vec::new();
        for s in 0..30 {
            let antes = tries.load(Ordering::Relaxed);
            let n = lp.tick(
                Some("active"),
                Screen::Gpu,
                true,
                &comm,
                t + Duration::from_secs(s),
                GpuState::Awake,
            );
            assert!(!n.reading); // tentou e falhou: "Indisponível"
            if tries.load(Ordering::Relaxed) > antes {
                at.push(s);
            }
        }
        assert_eq!(at, vec![0, 2, 4, 6, 16, 26]);
    }

    #[test]
    fn nvml_que_para_de_responder_e_reaberta() {
        let opens = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let (o, d) = (opens.clone(), drops.clone());
        // A primeira abre, mas não responde; a segunda responde.
        let mut lp = NvmlLoop::new(move || {
            let fail = if o.fetch_add(1, Ordering::Relaxed) == 0 {
                "tudo"
            } else {
                ""
            };
            Ok(Box::new(FakeNvml {
                drops: d.clone(),
                fail,
            }) as Box<dyn GpuApi>)
        });
        let t = Instant::now();
        let mut tick = |s| {
            lp.tick(
                Some("active"),
                Screen::Gpu,
                true,
                &comm,
                t + Duration::from_secs(s),
                GpuState::Awake,
            )
        };
        assert_eq!(tick(0).usage_pct, None);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert_eq!(tick(2).usage_pct, Some(42.0));
        assert_eq!(opens.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn processos_sem_vram_informada() {
        let v = merge_processes(vec![(7, None)], vec![], &|_| None);
        assert_eq!(v[0].vram_bytes, None); // "não disponível" ≠ zero
        assert_eq!(v[0].name, None); // comm falhou: sem nome
    }
}
