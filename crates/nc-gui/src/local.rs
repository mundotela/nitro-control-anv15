//! Worker de leituras locais: CPU, RAM, discos, bateria e dados do
//! notebook. A janela lê esses dados por conta própria (arquitetura),
//! em thread separada — nada de arquivo na thread que desenha.
//! A NVIDIA ficou em `nvml.rs`, numa thread própria: abrir ou
//! consultar a placa pode demorar e CPU/memória/disco não esperam.
//!
//! O que calcula está em funções puras (`parse_meminfo`,
//! `parse_diskstats`, `DiskRate`, `group_programs`...) para testar
//! sem o notebook; o que lê recebe `root` para apontar a uma árvore
//! falsa.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use nc_hw::SysfsHw;

use crate::state::{Battery, DiskSpace, Local, ProgramMem, Screen};

const TICK: Duration = Duration::from_secs(1);
/// Bateria: leitura passa por WMI/EC, sem pressa.
const SLOW_TICK: Duration = Duration::from_secs(5);
/// statvfs de `/` e `/boot/efi`.
const DISK_TICK: Duration = Duration::from_secs(10);
/// Leitura acima disso é volta de suspensão ou máquina parada: a taxa
/// sairia errada — não gera número.
const RATE_GAP: Duration = Duration::from_secs(5);
/// Sem quadro novo por esse tempo, a janela conta como oculta. Os
/// quadros vêm a ~4 Hz, mas arrastar a janela entre monitores os
/// atrasa: um prazo curto fecharia e reabriria a NVML à toa.
const VISIBLE_MS: u64 = 3_000;
const PAGE_BYTES: u64 = 4096;
const TOP_PROGRAMS: usize = 8;

/// O que os leitores em segundo plano precisam saber da janela: a
/// tela atual e se ela está visível. Tudo atômico — ninguém bloqueia.
/// A visibilidade expira sozinha quando os quadros param de chegar
/// (janela fechada ou oculta); `hide()` fecha na hora (minimizada).
pub struct WorkerCtl {
    epoch: Instant,
    screen: AtomicU8,
    last_frame_ms: AtomicU64,
}

impl WorkerCtl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            screen: AtomicU8::new(0),
            last_frame_ms: AtomicU64::new(0),
        })
    }

    pub fn set_screen(&self, s: Screen) {
        self.screen.store(s.index(), Ordering::Relaxed);
    }

    pub fn screen(&self) -> Screen {
        Screen::from_index(self.screen.load(Ordering::Relaxed))
    }

    /// Chamado a cada `ui()` desenhado com a janela visível.
    pub fn mark_frame(&self) {
        self.last_frame_ms
            .store(self.epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// Janela minimizada informada pelo compositor: esconde na hora,
    /// sem esperar os quadros expirarem.
    pub fn hide(&self) {
        self.last_frame_ms.store(0, Ordering::Relaxed);
    }

    /// A janela desenhou um quadro há menos de `VISIBLE_MS`.
    pub fn visible(&self) -> bool {
        let last = self.last_frame_ms.load(Ordering::Relaxed);
        last != 0 && (self.epoch.elapsed().as_millis() as u64).saturating_sub(last) < VISIBLE_MS
    }
}

pub fn spawn(tx: Sender<Local>, ctl: Arc<WorkerCtl>) {
    let _ = std::thread::Builder::new()
        .name("nc-local".into())
        .spawn(move || run(tx, ctl));
}

fn run(tx: Sender<Local>, ctl: Arc<WorkerCtl>) {
    // Apoio a captura: NC_GUI_SYSFS_ROOT aponta as leituras de BAT1,
    // dmi e cpu_core/cpu_atom para uma árvore falsa; NC_GUI_PROC_ROOT
    // faz o mesmo com /proc (meminfo, diskstats, statm e comm).
    let root = PathBuf::from(std::env::var("NC_GUI_SYSFS_ROOT").unwrap_or_else(|_| "/".into()));
    let proc_root =
        PathBuf::from(std::env::var("NC_GUI_PROC_ROOT").unwrap_or_else(|_| "/proc".into()));
    let hw = SysfsHw::new(&root);
    let mut sys = loop {
        match sysinfo::System::new() {
            Ok(s) => break s,
            Err(e) => {
                eprintln!("nitro-control: sysinfo não iniciou: {e}");
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    };

    // Dados de uma vez só: nomes e a separação de núcleos.
    let mut product_name = hw.product_name().ok();
    let mut cpu_name = cpu_brand(&sys);
    let bios_version = hw.bios_version().ok();
    let os_name = os_pretty_name();
    let kernel_release = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim_end_matches('\n').to_string())
        .ok();
    let p_threads = fs::read_to_string(root.join("sys/devices/cpu_core/cpus"))
        .ok()
        .map(|s| parse_cpus_list(&s))
        .unwrap_or_default();
    let e_threads = fs::read_to_string(root.join("sys/devices/cpu_atom/cpus"))
        .ok()
        .map(|s| parse_cpus_list(&s))
        .unwrap_or_default();

    let mut battery = Battery::default();
    let mut disks_space = Vec::new();
    let mut rate = DiskRate::default();
    let mut disk_dev: Option<String> = None;
    let mut nvme_temp = None;
    let mut programs = Vec::new();
    let mut slow = Instant::now() - SLOW_TICK;
    let mut disk_at = Instant::now() - DISK_TICK;
    let mut memdisk_at = Instant::now() - SLOW_TICK;

    loop {
        let now = Instant::now();
        let screen = ctl.screen();
        sys.refresh_cpu_usage();

        // Frequência por thread: 1 s e só na tela Processador.
        let cpu_freq_mhz: Vec<u32> = if screen == Screen::Cpu {
            sys.refresh_cpu_frequency();
            sys.cpus().iter().map(|c| c.frequency() as u32).collect()
        } else {
            Vec::new()
        };

        let mem = fs::read_to_string(proc_root.join("meminfo"))
            .ok()
            .map(|s| parse_meminfo(&s));

        // disco físico: resolve uma vez pelo dispositivo que monta "/".
        if disk_dev.is_none() {
            disk_dev = read_diskstats(&proc_root).and_then(|stats| {
                pick_disk(&stats, root_block(&proc_root).and_then(whole_disk_of))
            });
        }
        let (disk_read_bps, disk_write_bps) = read_diskstats(&proc_root)
            .and_then(|stats| {
                disk_dev
                    .as_ref()
                    .and_then(|d| stats.get(d))
                    .map(|&(r, w)| (r, w))
            })
            .map(|(r, w)| rate.sample(r, w, now))
            .unwrap_or((None, None));

        if now.duration_since(slow) >= SLOW_TICK {
            slow = now;
            // Só arquivos de BAT1 — a janela nunca lê `$NS` (regra 4:
            // cada leitura gera linha no log do kernel).
            battery = Battery {
                capacity_pct: hw.battery_capacity_pct().ok(),
                status: hw.battery_status().ok(),
                charge_full_uah: hw.battery_charge_full_uah().ok(),
                charge_full_design_uah: hw.battery_charge_full_design_uah().ok(),
                cycle_count: hw.battery_cycle_count().ok(),
                current_now_ua: hw.battery_current_now_ua().ok(),
                voltage_now_uv: hw.battery_voltage_now_uv().ok(),
            };
            if product_name.is_none() {
                product_name = hw.product_name().ok();
            }
            if cpu_name.is_none() {
                cpu_name = cpu_brand(&sys);
            }
        }

        // statvfs: 10 s, na Visão geral e em Memória e disco.
        if matches!(screen, Screen::Overview | Screen::MemDisk)
            && now.duration_since(disk_at) >= DISK_TICK
        {
            disk_at = now;
            disks_space = read_disk_spaces(&root);
        }

        // Temperatura do NVMe e programas por memória: 5 s e só em
        // Memória e disco. Ao sair da tela o estado limpa — nada de
        // valor velho esperando a volta.
        if screen == Screen::MemDisk {
            if now.duration_since(memdisk_at) >= SLOW_TICK {
                memdisk_at = now;
                nvme_temp = nvme_temp_mc(&root);
                programs = group_programs(read_programs(&proc_root), TOP_PROGRAMS);
            }
        } else {
            memdisk_at = now - SLOW_TICK;
            nvme_temp = None;
            programs = Vec::new();
        }

        let (ram_used, ram_avail, ram_cache) = match &mem {
            Some(m) => (
                m.total.checked_sub(m.available.unwrap_or(m.total)),
                m.available,
                Some(m.cache),
            ),
            None => (None, None, None),
        };
        let (ram_used_bytes, ram_total_bytes) = match &mem {
            Some(m) => (ram_used.map(|kb| kb * 1024), Some(m.total * 1024)),
            None => (None, None),
        };
        let ram_available_bytes = ram_avail.map(|kb| kb * 1024);
        let ram_cache_bytes = ram_cache.map(|kb| kb * 1024);
        let (swap_used, swap_total) = match &mem {
            Some(m) => (
                Some(m.swap_total.saturating_sub(m.swap_free) * 1024),
                Some(m.swap_total * 1024),
            ),
            None => (None, None),
        };

        let _ = tx.send(Local {
            cpu_usage_pct: Some(sys.global_cpu_usage()),
            cpu_threads_pct: sys.cpus().iter().map(|c| c.usage()).collect(),
            cpu_freq_mhz,
            cpu_p_threads: p_threads.clone(),
            cpu_e_threads: e_threads.clone(),
            ram_used_bytes,
            ram_total_bytes,
            ram_available_bytes,
            ram_cache_bytes,
            swap_used_bytes: swap_used,
            swap_total_bytes: swap_total,
            disks: disks_space.clone(),
            disk_used_bytes: disks_space.first().and_then(|d| d.used_bytes),
            disk_total_bytes: disks_space.first().and_then(|d| d.total_bytes),
            disk_read_bps,
            disk_write_bps,
            nvme_temp_mc: nvme_temp,
            programs: programs.clone(),
            battery: battery.clone(),
            // Quem preenche é `nvml.rs`; `UiState::set_local` mantém
            // o que já estava na tela.
            nvidia: crate::state::Nvidia::default(),
            product_name: product_name.clone(),
            cpu_name: cpu_name.clone(),
            bios_version: bios_version.clone(),
            os_name: os_name.clone(),
            kernel_release: kernel_release.clone(),
        });
        std::thread::sleep(TICK);
    }
}

// ---------- meminfo ----------

/// `/proc/meminfo` em kB. Campo ausente zera — quem consome decide o
/// que vira `None` (MemAvailable, por exemplo, impede o "em uso").
#[derive(Debug, Default, PartialEq)]
pub struct MemInfo {
    pub total: u64,
    pub available: Option<u64>,
    /// `Buffers + Cached + SReclaimable` — o cache não se soma ao uso.
    pub cache: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

fn meminfo_kb(s: &str, key: &str) -> Option<u64> {
    s.lines()
        .find_map(|l| l.strip_prefix(key).and_then(|v| v.strip_prefix(':')))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
}

pub fn parse_meminfo(s: &str) -> MemInfo {
    let kb = |k: &str| meminfo_kb(s, k).unwrap_or(0);
    MemInfo {
        total: kb("MemTotal"),
        available: meminfo_kb(s, "MemAvailable"),
        cache: kb("Buffers") + kb("Cached") + kb("SReclaimable"),
        swap_total: kb("SwapTotal"),
        swap_free: kb("SwapFree"),
    }
}

// ---------- núcleos P/E ----------

/// Lista de threads do `cpu_core`/`cpu_atom`: "0-7", "8-11" e
/// "0,2-3". Arquivo ausente ou vazio dá lista vazia — a tela mostra
/// as threads sem separar.
pub fn parse_cpus_list(s: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in s.trim().split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                    // Trava sanidade: nunca mais que 512 threads.
                    out.extend(a..=b.min(a + 511));
                }
            }
            None => {
                if let Ok(n) = part.trim().parse::<u32>() {
                    out.push(n);
                }
            }
        }
    }
    out
}

// ---------- diskstats ----------

/// (setores lidos, setores escritos) por dispositivo.
pub fn parse_diskstats(s: &str) -> BTreeMap<String, (u64, u64)> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some((
                f.get(2)?.to_string(),
                (f.get(5)?.parse().ok()?, f.get(9)?.parse().ok()?),
            ))
        })
        .collect()
}

/// Só disco físico: `nvme0n1`, `sda`, `mmcblk0` — nunca partição
/// (`nvme0n1p1`, `sda1`, `mmcblk0p1`) nem `dm-*`/`loop`/`zram`, para
/// não somar a mesma gravação duas vezes.
pub fn is_whole_disk(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if let Some(r) = name.strip_prefix("nvme") {
        // "0n1": controladora, 'n', namespace.
        let Some((ctrl, ns)) = r.split_once('n') else {
            return false;
        };
        return digits(ctrl) && digits(ns);
    }
    if let Some(r) = name.strip_prefix("mmcblk") {
        return digits(r);
    }
    for p in ["sd", "vd", "xvd"] {
        if let Some(r) = name.strip_prefix(p) {
            return !r.is_empty() && r.chars().all(|c| c.is_ascii_lowercase());
        }
    }
    false
}

/// Escolhe o disco a medir: o que monta `/` quando dá para resolver;
/// senão o primeiro disco físico da lista.
pub fn pick_disk(
    stats: &BTreeMap<String, (u64, u64)>,
    root_disk: Option<String>,
) -> Option<String> {
    if let Some(d) = root_disk
        && is_whole_disk(&d)
        && stats.contains_key(&d)
    {
        return Some(d);
    }
    stats.keys().find(|k| is_whole_disk(k)).cloned()
}

/// major:minor do dispositivo que monta `/` no mountinfo.
fn root_block(proc_root: &Path) -> Option<(u64, u64)> {
    let s = fs::read_to_string(proc_root.join("self/mountinfo")).ok()?;
    s.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.get(4) == Some(&"/")).then_some(())?;
        let (maj, min) = f.get(2)?.split_once(':')?;
        Some((maj.parse().ok()?, min.parse().ok()?))
    })
}

/// Do dispositivo (possível partição) ao disco inteiro: sobe na
/// árvore até o primeiro nome de disco físico (`nvme0n1p1` →
/// `nvme0n1`, `sda1` → `sda`). `dm-*` não tem disco acima: `None`.
fn whole_disk_of((maj, min): (u64, u64)) -> Option<String> {
    let d = fs::canonicalize(format!("/sys/dev/block/{maj}:{min}")).ok()?;
    whole_disk_in(&d)
}

fn whole_disk_in(dir: &Path) -> Option<String> {
    dir.ancestors()
        .filter_map(|a| a.file_name()?.to_str())
        .find(|n| is_whole_disk(n))
        .map(str::to_string)
}

/// Taxa de leitura/gravação: diferença de setores ×512 pelo tempo
/// real entre as leituras. Sem número na primeira leitura, quando o
/// contador diminui e após uma lacuna grande (volta da suspensão).
#[derive(Default)]
pub struct DiskRate {
    prev: Option<(Instant, u64, u64)>,
}

impl DiskRate {
    /// Devolve (leitura, gravação) em B/s; `None` quando não calcula.
    pub fn sample(&mut self, rd: u64, wr: u64, at: Instant) -> (Option<u64>, Option<u64>) {
        let prev = self.prev.replace((at, rd, wr));
        let Some((t0, r0, w0)) = prev else {
            return (None, None);
        };
        let dt = at.duration_since(t0).as_secs_f64();
        if dt < 0.2 || dt > RATE_GAP.as_secs_f64() || rd < r0 || wr < w0 {
            return (None, None);
        }
        let bps = |a: u64, b: u64| ((a - b) as f64 * 512.0 / dt) as u64;
        (Some(bps(rd, r0)), Some(bps(wr, w0)))
    }
}

fn read_diskstats(proc_root: &Path) -> Option<BTreeMap<String, (u64, u64)>> {
    fs::read_to_string(proc_root.join("diskstats"))
        .ok()
        .map(|s| parse_diskstats(&s))
}

// ---------- espaço em disco ----------

/// Conta do `df`, (total, usado, livre): usado = blocos totais menos
/// `f_bfree`; livre = `f_bavail`. O espaço reservado do sistema não
/// entra em nenhum dos dois, por isso eles não fecham com o total.
pub fn disk_usage_bytes(blocks: u64, bfree: u64, bavail: u64, frsize: u64) -> (u64, u64, u64) {
    (
        blocks * frsize,
        blocks.saturating_sub(bfree) * frsize,
        bavail * frsize,
    )
}

fn statvfs_space(path: &Path) -> Option<(u64, u64, u64)> {
    let st = rustix::fs::statvfs(path).ok()?;
    let bs = if st.f_frsize > 0 {
        st.f_frsize
    } else {
        st.f_bsize
    };
    Some(disk_usage_bytes(st.f_blocks, st.f_bfree, st.f_bavail, bs))
}

/// As partições do protótipo: Sistema (`/`) e Inicialização
/// (`/boot/efi`). Uma que falha aparece com campos `None` — a tela
/// mostra "Indisponível" só nela, nunca "0 de 0".
fn read_disk_spaces(root: &Path) -> Vec<DiskSpace> {
    [
        ("Sistema", "mnt", "Montado em /"),
        ("Inicialização", "boot/efi", "Montado em /boot/efi"),
    ]
    .iter()
    .map(|(label, rel, mount_text)| {
        let path = if *rel == "mnt" {
            // "/" de verdade: no root real é a própria raiz; numa
            // árvore falsa é a pasta — statvfs vale nos dois.
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        let sp = statvfs_space(&path);
        DiskSpace {
            label: label.to_string(),
            mount: mount_text.to_string(),
            total_bytes: sp.map(|(t, _, _)| t),
            used_bytes: sp.map(|(_, u, _)| u),
            free_bytes: sp.map(|(_, _, f)| f),
        }
    })
    .collect()
}

// ---------- NVMe ----------

/// hwmon de nome `nvme`, `temp1_input` (m°C).
fn nvme_temp_mc(root: &Path) -> Option<i64> {
    let dir = root.join("sys/class/hwmon");
    for e in fs::read_dir(dir).ok()?.flatten() {
        let is_nvme = fs::read_to_string(e.path().join("name"))
            .ok()
            .is_some_and(|s| s.trim() == "nvme");
        if is_nvme {
            return fs::read_to_string(e.path().join("temp1_input"))
                .ok()?
                .trim()
                .parse()
                .ok();
        }
    }
    None
}

// ---------- programas por memória ----------

/// `statm`: residente menos compartilhada, em bytes.
pub fn statm_bytes(s: &str) -> Option<u64> {
    let mut it = s.split_whitespace();
    it.next()?; // size
    let resident: u64 = it.next()?.parse().ok()?;
    let shared: u64 = it.next()?.parse().ok()?;
    Some(resident.saturating_sub(shared) * PAGE_BYTES)
}

/// (nome do `comm`, bytes) por processo em `dir` (o /proc). Processo
/// que some no meio da leitura é pulado; o nome é só o `comm` —
/// a linha de comando nunca é lida (pode conter senha).
pub fn read_programs(dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        if !name
            .to_str()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(statm) = fs::read_to_string(e.path().join("statm")) else {
            continue;
        };
        let Ok(comm) = fs::read_to_string(e.path().join("comm")) else {
            continue;
        };
        if let Some(bytes) = statm_bytes(&statm) {
            out.push((comm.trim_end_matches('\n').to_string(), bytes));
        }
    }
    out
}

/// Soma por nome de programa e ordena do maior consumidor.
pub fn group_programs(procs: Vec<(String, u64)>, top: usize) -> Vec<ProgramMem> {
    let mut by_name: BTreeMap<String, u64> = BTreeMap::new();
    for (name, bytes) in procs {
        *by_name.entry(name).or_default() += bytes;
    }
    let mut v: Vec<ProgramMem> = by_name
        .into_iter()
        .map(|(name, bytes)| ProgramMem { name, bytes })
        .collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    v.truncate(top);
    v
}

// ---------- dados do notebook ----------

/// "Pop!_OS 24.04 LTS" de `/etc/os-release` + o ambiente de área de
/// trabalho quando declarado ("Pop!_OS 24.04 LTS com COSMIC").
fn os_pretty_name() -> Option<String> {
    let os = fs::read_to_string("/etc/os-release").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("PRETTY_NAME="))
            .map(|v| v.trim_matches('"').to_string())
    })?;
    match std::env::var("XDG_CURRENT_DESKTOP") {
        Ok(d) if !d.is_empty() => Some(format!("{os} com {d}")),
        _ => Some(os),
    }
}

fn cpu_brand(sys: &sysinfo::System) -> Option<String> {
    let brand = sys.cpus().first().map(|c| c.brand().to_string())?;
    let short = short_cpu(&brand);
    (!short.is_empty()).then_some(short)
}

/// "13th Gen Intel(R) Core(TM) i5-13420H" -> "i5-13420H"
fn short_cpu(brand: &str) -> String {
    let b = brand.replace("Intel(R)", "").replace("Core(TM)", "");
    let b = b.split_once("Gen ").map_or(b.as_str(), |(_, r)| r);
    b.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       16276056 kB\n\
                           MemFree:         4201024 kB\n\
                           MemAvailable:    8810816 kB\n\
                           Buffers:          524288 kB\n\
                           Cached:          3145728 kB\n\
                           SwapCached:            0 kB\n\
                           SReclaimable:     524288 kB\n\
                           SwapTotal:       4194304 kB\n\
                           SwapFree:        3887104 kB\n";

    #[test]
    fn meminfo_uso_cache_e_swap() {
        let m = parse_meminfo(MEMINFO);
        assert_eq!(m.total, 16_276_056);
        assert_eq!(m.available, Some(8_810_816));
        // em uso = total - disponível
        assert_eq!(m.total - m.available.unwrap(), 7_465_240);
        // cache = Buffers + Cached + SReclaimable
        assert_eq!(m.cache, 524_288 + 3_145_728 + 524_288);
        assert_eq!(m.swap_total - m.swap_free, 307_200);
    }

    #[test]
    fn meminfo_swap_zero_e_campo_ausente() {
        let m = parse_meminfo("MemTotal: 100 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
        assert_eq!(m.swap_total - m.swap_free, 0);
        assert_eq!(m.available, None); // sem MemAvailable não há "em uso"
        assert_eq!(m.cache, 0);
    }

    #[test]
    fn disco_em_uso_igual_ao_df() {
        // df: used = blocks - f_bfree; avail = f_bavail.
        // 90 livres, dos quais 10 reservados: usado 10, livre 80.
        let (total, used, free) = disk_usage_bytes(100, 90, 80, 4096);
        assert_eq!(total, 100 * 4096);
        assert_eq!(used, 10 * 4096);
        assert_eq!(free, 80 * 4096);
    }

    #[test]
    fn diskstats_sem_particao_nem_dm() {
        let s = "259 0 nvme0n1 1 0 100 0 1 0 200 0 0 0\n\
                 259 1 nvme0n1p1 1 0 50 0 1 0 60 0 0 0\n\
                 253 0 dm-0 1 0 60 0 1 0 70 0 0 0\n\
                 8 0 sda 1 0 70 0 1 0 80 0 0 0\n";
        let stats = parse_diskstats(s);
        assert_eq!(stats["nvme0n1"], (100, 200));
        assert!(is_whole_disk("nvme0n1"));
        assert!(!is_whole_disk("nvme0n1p1"));
        assert!(!is_whole_disk("dm-0"));
        assert!(is_whole_disk("sda"));
        assert!(!is_whole_disk("sda1"));
        assert!(!is_whole_disk("loop0"));
        // Prefere o disco informado pela raiz; sem ele, o primeiro físico.
        assert_eq!(
            pick_disk(&stats, Some("sda".into())),
            Some("sda".to_string())
        );
        assert_eq!(pick_disk(&stats, None), Some("nvme0n1".to_string()));
        // Raiz em dm-* (LUKS/LVM): mede o disco físico, nunca o dm.
        assert_eq!(
            pick_disk(&stats, Some("dm-0".into())),
            Some("nvme0n1".to_string())
        );
        let d = "/sys/devices/pci0000:00/0000:00:06.0/0000:02:00.0/nvme/nvme0/nvme0n1/nvme0n1p3";
        assert_eq!(whole_disk_in(Path::new(d)).as_deref(), Some("nvme0n1"));
        assert_eq!(
            whole_disk_in(Path::new("/sys/devices/virtual/block/dm-0")),
            None
        );
    }

    #[test]
    fn nome_curto_do_processador() {
        assert_eq!(
            short_cpu("13th Gen Intel(R) Core(TM) i5-13420H"),
            "i5-13420H"
        );
        assert_eq!(short_cpu("Intel(R) Core(TM) i7-9750H"), "i7-9750H");
    }

    #[test]
    fn taxa_de_disco_bordas() {
        let t0 = Instant::now();
        let mut r = DiskRate::default();
        // Primeira leitura: só baseia.
        assert_eq!(r.sample(1_000, 500, t0), (None, None));
        // 2.048 setores em 1 s = 1 MiB/s.
        let (r1, w1) = r.sample(1_000 + 2_048, 500 + 1_024, t0 + Duration::from_secs(1));
        assert_eq!(r1, Some(1_048_576));
        assert_eq!(w1, Some(524_288));
        // Contador que diminui não gera número — e vira nova base.
        let t2 = t0 + Duration::from_secs(2);
        assert_eq!(r.sample(10, 10, t2), (None, None));
        let t3 = t0 + Duration::from_secs(3);
        let (r3, _) = r.sample(10 + 1_024, 10, t3);
        assert_eq!(r3, Some(524_288));
        // Volta da suspensão (lacuna grande) não gera número.
        let t4 = t3 + RATE_GAP + Duration::from_secs(60);
        assert_eq!(r.sample(2_000, 2_000, t4), (None, None));
    }

    #[test]
    fn lista_de_nucleos() {
        assert_eq!(parse_cpus_list("0-7\n"), vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(parse_cpus_list("8-11"), vec![8, 9, 10, 11]);
        assert_eq!(parse_cpus_list("0,2-3"), vec![0, 2, 3]);
        assert!(parse_cpus_list("").is_empty());
        assert!(parse_cpus_list("lixo").is_empty());
    }

    #[test]
    fn programas_agrupados_por_nome() {
        let pg = |x: u64| x * PAGE_BYTES;
        let v = group_programs(
            vec![
                ("firefox".into(), pg(100)),
                ("code".into(), pg(50)),
                ("firefox".into(), pg(30)),
                ("nome com espaço (e parênteses)".into(), pg(10)),
            ],
            8,
        );
        assert_eq!(v[0].name, "firefox");
        assert_eq!(v[0].bytes, pg(130));
        assert_eq!(v[1].name, "code");
        assert_eq!(v[2].name, "nome com espaço (e parênteses)");
    }

    #[test]
    fn programas_lendo_diretorio_com_processo_que_some() {
        let dir = std::env::temp_dir().join(format!("nc-proc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pid1 = dir.join("101");
        let pid2 = dir.join("102");
        let pid3 = dir.join("103");
        fs::create_dir_all(&pid1).unwrap();
        fs::create_dir_all(&pid2).unwrap();
        fs::create_dir_all(&pid3).unwrap();
        fs::write(pid1.join("statm"), "1000 500 100 0 0 0 0\n").unwrap();
        fs::write(pid1.join("comm"), "firefox\n").unwrap();
        // 102: some no meio — statm existe, comm não.
        fs::write(pid2.join("statm"), "900 400 50 0 0 0 0\n").unwrap();
        // 103: nome com espaço e parênteses.
        fs::write(pid3.join("statm"), "800 300 20 0 0 0 0\n").unwrap();
        fs::write(pid3.join("comm"), "app (teste) x\n").unwrap();
        let v = read_programs(&dir);
        assert_eq!(v.len(), 2);
        assert!(v.contains(&("firefox".into(), 400 * PAGE_BYTES)));
        assert!(v.contains(&("app (teste) x".into(), 280 * PAGE_BYTES)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn statm_residente_menos_compartilhada() {
        assert_eq!(statm_bytes("1000 500 100 0 0 0 0"), Some(400 * PAGE_BYTES));
        assert_eq!(statm_bytes("1000 50 900 0 0 0 0"), Some(0));
        assert_eq!(statm_bytes("lixo"), None);
    }
}
