//! Estado agregado da janela: último status, telemetria, leituras locais
//! e histórico de 3 minutos.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use nc_core::fans::{FanPair, PresetInfo};
use nc_core::{Devices, Status, Telemetry, VALID_CPU_TEMP, VALID_GPU_TEMP};

/// Pontos do histórico: um por segundo, janela de 180 s.
/// `None` deixa um vazio na linha, sem ligar os pontos.
pub const HISTORY_LEN: usize = 183;
pub const HISTORY_SPAN: Duration = Duration::from_secs(180);

/// Sem dado novo do serviço por 3 s, o que está na tela está vencido —
/// mesmo que o nome ainda esteja no barramento (proteção independente).
pub const STALE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy)]
pub struct HistoryPoint {
    /// Horário monotônico da leitura — o eixo x sai daqui, com "agora"
    /// à direita. Serviço parado avança o tempo e deixa vazio.
    pub at: Instant,
    pub cpu_c: Option<f32>,
    pub gpu_c: Option<f32>,
}

/// Saúde do serviço vista pela janela: presença no barramento +
/// validade do último dado recebido (relógio monotônico).
#[derive(Default)]
pub struct ServiceHealth {
    /// O serviço já respondeu alguma vez e não saiu do barramento.
    present: bool,
    /// Último dado recebido (GetStatus ou telemetria).
    last_fresh: Option<Instant>,
}

impl ServiceHealth {
    /// Chegou dado do barramento (status ou telemetria).
    pub fn on_data(&mut self, now: Instant) {
        self.present = true;
        self.last_fresh = Some(now);
    }

    /// O nome saiu do barramento ou a conexão caiu.
    pub fn on_down(&mut self) {
        self.present = false;
    }

    /// O nome ainda está no barramento (mesmo que vencido).
    pub fn present(&self) -> bool {
        self.present
    }

    /// Serviço utilizável: presente E com dado recente.
    pub fn is_up(&self, now: Instant) -> bool {
        self.present
            && self
                .last_fresh
                .is_some_and(|t| now.duration_since(t) <= STALE)
    }
}

/// Quebra uma série em trechos: `None` abre um vazio, e uma lacuna de
/// tempo maior que `gap` também — os pontos nunca são ligados por cima
/// de uma falta de dados.
pub fn history_runs<I>(it: I, gap: Duration) -> Vec<Vec<(Instant, f32)>>
where
    I: IntoIterator<Item = (Instant, Option<f32>)>,
{
    let mut runs: Vec<Vec<(Instant, f32)>> = Vec::new();
    for (at, v) in it {
        match v {
            Some(v) => {
                let quebra = runs
                    .last()
                    .and_then(|r| r.last())
                    .is_some_and(|(t, _)| at.duration_since(*t) > gap);
                if quebra || runs.last().is_none() {
                    runs.push(Vec::new());
                }
                if let Some(r) = runs.last_mut() {
                    r.push((at, v));
                }
            }
            None => runs.push(Vec::new()),
        }
    }
    runs.retain(|r| r.len() > 1);
    runs
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuState {
    /// Ainda não sabemos (sem leitura nem status).
    Unknown,
    /// runtime_status != suspended: consultar NVML é seguro.
    Awake,
    /// Suspensa: mostrar "Em repouso", nunca consultar.
    Sleeping,
}

/// Tipo de trabalho de um processo na placa, juntando as duas
/// listas da NVML por PID (mesmo PID nas duas = os dois).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuProcType {
    Graphics,
    Compute,
    Both,
}

impl GpuProcType {
    pub fn label(self) -> &'static str {
        match self {
            GpuProcType::Graphics => "Gráfico",
            GpuProcType::Compute => "Cálculo",
            GpuProcType::Both => "Gráfico e cálculo",
        }
    }
}

/// Um processo usando a placa. `vram_bytes: None` = a placa não
/// informa ("não disponível"), que é diferente de zero.
#[derive(Debug, Clone)]
pub struct GpuProc {
    pub pid: u32,
    /// Nome do `/proc/PID/comm` — nunca a linha de comando.
    pub name: Option<String>,
    pub ty: GpuProcType,
    pub vram_bytes: Option<u64>,
}

/// Estado da NVIDIA para a tela.
#[derive(Debug, Clone)]
pub struct Nvidia {
    pub state: GpuState,
    pub usage_pct: Option<f32>,
    /// `utilization_rates().memory` — tempo em que a VRAM foi lida ou
    /// gravada; não se calcula a partir da VRAM ocupada.
    pub mem_activity_pct: Option<f32>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub gpu_clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
    /// `power_usage()` em miliwatts.
    pub power_mw: Option<u32>,
    /// Limite informado pela placa; sem ele a escala usa 95 W.
    pub power_limit_mw: Option<u32>,
    pub name: Option<String>,
    pub driver: Option<String>,
    /// Só preenchida na tela Placa de vídeo, a cada 2 s.
    pub procs: Vec<GpuProc>,
    /// Ainda sem a primeira leitura desde que a NVML foi fechada por
    /// regra (outra tela, janela oculta) — não é falha.
    pub reading: bool,
}

impl Default for Nvidia {
    fn default() -> Self {
        Self {
            state: GpuState::Unknown,
            usage_pct: None,
            mem_activity_pct: None,
            vram_used_bytes: None,
            vram_total_bytes: None,
            gpu_clock_mhz: None,
            mem_clock_mhz: None,
            power_mw: None,
            power_limit_mw: None,
            name: None,
            driver: None,
            procs: Vec::new(),
            reading: true,
        }
    }
}

impl Nvidia {
    /// O que mostrar no campo sem valor: "Lendo…" enquanto a primeira
    /// leitura não chega; "Indisponível" só quando a leitura falhou.
    pub fn sem_valor(&self) -> &'static str {
        if self.reading {
            "Lendo…"
        } else {
            "Indisponível"
        }
    }

    /// Limite da escala de potência: o da placa, ou 95 W.
    pub fn power_scale_w(&self) -> f32 {
        self.power_limit_mw
            .map(|mw| mw as f32 / 1000.0)
            .unwrap_or(95.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Battery {
    pub capacity_pct: Option<i64>,
    pub status: Option<String>,
    /// Saúde para a tela Bateria (`BAT1`, leitura local — regra 4).
    pub charge_full_uah: Option<i64>,
    pub charge_full_design_uah: Option<i64>,
    pub cycle_count: Option<i64>,
    /// µA. O sinal não é confiável no driver ACPI: a direção vem de
    /// `status`.
    pub current_now_ua: Option<i64>,
    pub voltage_now_uv: Option<i64>,
}

impl Battery {
    /// Situação em português, a partir de `status` do kernel.
    pub fn situacao(&self) -> &'static str {
        match self.status.as_deref() {
            Some("Charging") if self.sem_corrente() => "carga parada",
            Some("Charging") => "carregando",
            Some("Discharging") => "descarregando",
            Some("Full") if self.terminando() => "terminando a carga",
            Some("Full") => "carga completa",
            Some("Not charging") => "carga parada",
            _ => "",
        }
    }

    /// "Full" com corrente ainda alta: visto na calibração real, em que a
    /// bateria marcou 100% e seguiu recebendo de 1,7 A a 0,2 A por quase
    /// uma hora.
    fn terminando(&self) -> bool {
        self.current_now_ua.is_some_and(|i| i.abs() > 100_000)
    }

    /// Parada perto dos 80%: o limite é a explicação provável.
    pub fn parada_no_limite(&self) -> bool {
        self.capacity_pct.is_some_and(|c| (78..=82).contains(&c))
            && (matches!(self.status.as_deref(), Some("Not charging" | "Full"))
                || (self.status.as_deref() == Some("Charging") && self.sem_corrente()))
    }

    /// Ao parar em 80%, este notebook mantém o status "Charging" com
    /// corrente zero (medido na M4): quem diz a verdade é a corrente.
    fn sem_corrente(&self) -> bool {
        self.current_now_ua == Some(0)
    }
}

/// Espaço de uma partição (`statvfs`). `None` = a leitura falhou —
/// vira "Indisponível", nunca "0 de 0".
#[derive(Debug, Clone)]
pub struct DiskSpace {
    pub label: String,
    pub mount: String,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    /// Livre para o usuário (`f_bavail`), como a coluna "Avail" do
    /// `df`: não inclui o espaço reservado do sistema.
    pub free_bytes: Option<u64>,
}

/// Um nome de programa e a memória somada dos processos com ele
/// (residente menos compartilhada — aproximado por definição).
#[derive(Debug, Clone)]
pub struct ProgramMem {
    pub name: String,
    pub bytes: u64,
}

/// Leituras locais que não passam pelo serviço (regra da arquitetura).
#[derive(Debug, Clone, Default)]
pub struct Local {
    pub cpu_usage_pct: Option<f32>,
    /// Uso por thread (0..100), na ordem do `sysinfo`.
    pub cpu_threads_pct: Vec<f32>,
    /// Frequência por thread em MHz; vazio fora da tela Processador.
    pub cpu_freq_mhz: Vec<u32>,
    /// Threads dos núcleos P e E (`cpu_core`/`cpu_atom`); vazias sem
    /// os arquivos — a tela mostra as threads sem separar.
    pub cpu_p_threads: Vec<u32>,
    pub cpu_e_threads: Vec<u32>,
    pub ram_used_bytes: Option<u64>,
    pub ram_total_bytes: Option<u64>,
    pub ram_available_bytes: Option<u64>,
    /// `Buffers + Cached + SReclaimable`.
    pub ram_cache_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    /// Partições do protótipo: Sistema (`/`) e Inicialização
    /// (`/boot/efi`). Sem partição, a lista vem vazia.
    pub disks: Vec<DiskSpace>,
    /// Atalho para o primeiro disco — a Visão geral mostra só ele.
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
    pub disk_read_bps: Option<u64>,
    pub disk_write_bps: Option<u64>,
    /// hwmon `nvme`, 5 s e só na tela Memória e disco.
    pub nvme_temp_mc: Option<i64>,
    /// Top programas por memória, 5 s e só na tela Memória e disco.
    pub programs: Vec<ProgramMem>,
    pub battery: Battery,
    pub nvidia: Nvidia,
    pub product_name: Option<String>,
    pub cpu_name: Option<String>,
    /// Para "Estado do controle" na tela Sistema (leituras de uma vez).
    pub bios_version: Option<String>,
    pub os_name: Option<String>,
    pub kernel_release: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Overview,
    Fans,
    Cpu,
    Gpu,
    MemDisk,
    Battery,
    Keyboard,
    System,
}

impl Screen {
    /// Posição em `SCREENS` — usada para passar a tela atual aos
    /// leitores em segundo plano por um inteiro atômico.
    pub fn index(self) -> u8 {
        SCREENS.iter().position(|(s, _)| *s == self).unwrap_or(0) as u8
    }

    pub fn from_index(i: u8) -> Self {
        SCREENS.get(i as usize).map(|(s, _)| *s).unwrap_or_default()
    }
}

pub const SCREENS: &[(Screen, &str)] = &[
    (Screen::Overview, "Visão geral"),
    (Screen::Fans, "Ventoinhas"),
    (Screen::Cpu, "Processador"),
    (Screen::Gpu, "Placa de vídeo"),
    (Screen::MemDisk, "Memória e disco"),
    (Screen::Battery, "Bateria"),
    (Screen::Keyboard, "Teclado"),
    (Screen::System, "Sistema"),
];

/// Tudo que a tela precisa para desenhar um quadro.
#[derive(Default)]
pub struct UiState {
    pub screen: Screen,
    /// `None` enquanto o serviço nunca respondeu.
    pub status: Option<Status>,
    /// Presença + validade do serviço — ver `ServiceHealth`.
    pub health: ServiceHealth,
    pub tele: Option<Telemetry>,
    pub local: Local,
    pub history: VecDeque<HistoryPoint>,
    /// Históricos das telas Processador, Placa de vídeo e Memória e
    /// disco — um ponto por segundo como `history`, `None` = vazio.
    pub hist_cpu_use: VecDeque<(Instant, Option<f32>)>,
    pub hist_gpu_use: VecDeque<(Instant, Option<f32>)>,
    pub hist_gpu_mem: VecDeque<(Instant, Option<f32>)>,
    pub hist_vram_gb: VecDeque<(Instant, Option<f32>)>,
    pub hist_gpu_w: VecDeque<(Instant, Option<f32>)>,
    pub hist_ram_gb: VecDeque<(Instant, Option<f32>)>,
    pub hist_disk_r: VecDeque<(Instant, Option<f32>)>,
    pub hist_disk_w: VecDeque<(Instant, Option<f32>)>,
    /// Horário do último ponto empurrado ao histórico (~1/s).
    pub last_hist_push: Option<Instant>,
    /// Aba do histórico na tela Placa de vídeo (Uso/VRAM/Temp/Pot.).
    pub gpu_tab: usize,
    /// Aba do histórico em Memória e disco (RAM/Disco).
    pub mem_tab: usize,
    /// Valores exibidos com animação (o ponteiro tem 0,7 s de transição).
    pub shown: Shown,
    /// Presets conhecidos (fábrica + salvos), do `ListPresets`.
    pub presets: Vec<PresetInfo>,
    /// Bateria/teclado/perfil lidos e mantidos pelo serviço
    /// (`GetDevices` na conexão e a cada `StateChanged`) — a janela
    /// não lê nenhum arquivo de `$NS` (regra 4, armadilha 10).
    pub devices: Option<Devices>,
    /// Confirmação de calibração aberta na tela Bateria.
    pub calib_confirm: bool,
    /// Ajuste aplicado no serviço, do `GetFanConfig`.
    pub fan_cfg: Option<FanPair>,
    /// Rascunho de edição na tela Ventoinhas (arrasto de ponto/linha).
    /// Só vai ao hardware quando o usuário solta e o serviço confirma.
    pub draft: Option<FanPair>,
    /// `true` enquanto um ponto/linha está sendo arrastado: uma
    /// atualização do serviço não pode descartar o rascunho.
    pub dragging: bool,
    /// Pedido de preset/ajuste aguardando o serviço confirmar — só
    /// aparece como ativo depois da confirmação.
    pub pending: Option<String>,
    /// Último pedido recusado, com o motivo, para mostrar na tela.
    pub refused: Option<String>,
    /// Nome digitado em "Salvar como preset" na tela Ventoinhas.
    pub save_name: String,
    /// Opções do cartão "Comportamento" (GetOptions — M6).
    pub options: Option<nc_core::BehaviorOptions>,
    /// Pedido `SetOptions` ainda sem a confirmação — o interruptor não
    /// vira antes do serviço aceitar.
    pub opt_pending: Option<String>,
}

impl UiState {
    /// Serviço utilizável neste instante (presente e com dados frescos).
    pub fn service_up(&self, now: Instant) -> bool {
        self.health.is_up(now)
    }

    /// O nome ainda está no barramento (mesmo que vencido).
    pub fn health_present(&self) -> bool {
        self.health.present()
    }
}

#[derive(Default)]
pub struct Shown {
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub cpu_fan: Option<f32>,
    pub gpu_fan: Option<f32>,
}

impl UiState {
    /// Um ponto por batida (~1 s), posicionado pelo horário da leitura.
    /// Com o serviço fora, `t` é `None` e o ponto entra vazio — o
    /// gráfico avança e deixa um buraco em vez de congelar.
    pub fn push_history(&mut self, t: Option<&Telemetry>, now: Instant) {
        let p = HistoryPoint {
            at: now,
            cpu_c: t.and_then(|t| {
                (t.valid_mask & VALID_CPU_TEMP != 0).then_some(t.cpu_temp_mc as f32 / 1000.0)
            }),
            gpu_c: t.and_then(|t| {
                (t.valid_mask & VALID_GPU_TEMP != 0).then_some(t.gpu_temp_mc as f32 / 1000.0)
            }),
        };
        self.history.push_back(p);
        while self.history.len() > HISTORY_LEN
            || self
                .history
                .front()
                .is_some_and(|f| now.duration_since(f.at) > HISTORY_SPAN + Duration::from_secs(5))
        {
            self.history.pop_front();
        }
        // Mesma batida para as séries das telas novas: leituras locais
        // valem mesmo com o serviço parado; as da NVIDIA vêm como
        // `None` quando ela dorme ou a NVML está fechada.
        let n = &self.local.nvidia;
        push_line(&mut self.hist_cpu_use, now, self.local.cpu_usage_pct);
        push_line(&mut self.hist_gpu_use, now, n.usage_pct);
        push_line(&mut self.hist_gpu_mem, now, n.mem_activity_pct);
        push_line(
            &mut self.hist_vram_gb,
            now,
            n.vram_used_bytes.map(|b| b as f32 / 1_073_741_824.0),
        );
        push_line(
            &mut self.hist_gpu_w,
            now,
            n.power_mw.map(|mw| mw as f32 / 1000.0),
        );
        push_line(
            &mut self.hist_ram_gb,
            now,
            self.local
                .ram_used_bytes
                .map(|b| b as f32 / 1_073_741_824.0),
        );
        push_line(
            &mut self.hist_disk_r,
            now,
            self.local.disk_read_bps.map(|b| b as f32),
        );
        push_line(
            &mut self.hist_disk_w,
            now,
            self.local.disk_write_bps.map(|b| b as f32),
        );
        self.last_hist_push = Some(now);
    }
}

impl UiState {
    /// Troca as leituras locais sem mexer na NVIDIA: ela chega por
    /// outra thread, em outro ritmo, e apagá-la aqui faria a tela
    /// piscar "Indisponível" a cada segundo.
    pub fn set_local(&mut self, mut l: Local) {
        l.nvidia = std::mem::take(&mut self.local.nvidia);
        self.local = l;
    }
}

/// Empurra um ponto na série de 3 min e apara a janela — a mesma
/// regra de `push_history`, para uma série simples.
pub fn push_line(q: &mut VecDeque<(Instant, Option<f32>)>, now: Instant, v: Option<f32>) {
    q.push_back((now, v));
    while q.len() > HISTORY_LEN
        || q.front()
            .is_some_and(|(t, _)| now.duration_since(*t) > HISTORY_SPAN + Duration::from_secs(5))
    {
        q.pop_front();
    }
}

impl UiState {
    pub fn animate(shown: &mut Option<f32>, target: Option<f32>, dt: f32) {
        match target {
            None => *shown = None,
            Some(t) => match shown {
                Some(v) => {
                    let k = (dt / 0.7).clamp(0.0, 1.0);
                    *v += (t - *v) * k;
                    if (t - *v).abs() < 0.5 {
                        *v = t;
                    }
                }
                slot => *slot = Some(t),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tele() -> Telemetry {
        Telemetry {
            cpu_temp_mc: 58_000,
            gpu_temp_mc: 48_000,
            cpu_fan_rpm: 2_700,
            gpu_fan_rpm: 2_600,
            req_cpu_pct: 0,
            req_gpu_pct: 0,
            curve_cpu_mc: 58_000,
            curve_gpu_mc: 48_000,
            control: nc_core::ControlState::Normal,
            valid_mask: 15,
            note: String::new(),
        }
    }

    #[test]
    fn historico_corta_na_janela() {
        let mut u = UiState::default();
        let t0 = Instant::now();
        for i in 0..200 {
            u.push_history(Some(&tele()), t0 + Duration::from_secs(i));
        }
        assert!(u.history.len() <= HISTORY_LEN);
        assert_eq!(u.history.back().and_then(|p| p.cpu_c), Some(58.0));
    }

    #[test]
    fn historico_vazio_em_falha() {
        let mut u = UiState::default();
        let t = Telemetry {
            valid_mask: 0,
            note: "x".into(),
            ..tele()
        };
        u.push_history(Some(&t), Instant::now());
        let p = u.history.back().copied();
        assert!(p.is_some_and(|p| p.cpu_c.is_none() && p.gpu_c.is_none()));
        // Sem serviço o ponto também entra — vazio, mas o tempo avança.
        u.push_history(None, Instant::now());
        let p = u.history.back().copied();
        assert!(p.is_some_and(|p| p.cpu_c.is_none() && p.gpu_c.is_none()));
    }

    #[test]
    fn servico_no_barramento_mas_sem_telemetria_vence() {
        let mut h = ServiceHealth::default();
        let t0 = Instant::now();
        h.on_data(t0);
        assert!(h.is_up(t0));
        assert!(h.is_up(t0 + Duration::from_secs(2)));
        // O nome continua no barramento, mas sem dado novo por 3 s os
        // valores estão vencidos — não podem parecer atuais.
        assert!(!h.is_up(t0 + STALE + Duration::from_millis(1)));
    }

    #[test]
    fn servico_sai_do_barramento() {
        let mut h = ServiceHealth::default();
        let t0 = Instant::now();
        h.on_data(t0);
        assert!(h.is_up(t0));
        h.on_down();
        assert!(!h.is_up(t0));
        assert!(!h.is_up(t0 + Duration::from_secs(60)));
    }

    #[test]
    fn servico_que_volta_se_recupera() {
        let mut h = ServiceHealth::default();
        let t0 = Instant::now();
        h.on_data(t0);
        h.on_down();
        assert!(!h.is_up(t0 + Duration::from_secs(5)));
        // O worker reconecta e os dados voltam a fluir.
        h.on_data(t0 + Duration::from_secs(10));
        assert!(h.is_up(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn historico_quebra_em_vazio() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let pontos = [
            (t0, Some(50.0)),
            (t0 + s(1), Some(51.0)),
            (t0 + s(2), None), // serviço fora
            (t0 + s(3), None),
            (t0 + s(4), Some(52.0)), // voltou
            (t0 + s(5), Some(53.0)),
        ];
        let runs = history_runs(pontos, s(3));
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].len(), 2);
        assert_eq!(runs[1].len(), 2);
    }

    #[test]
    fn historico_quebra_em_lacuna_de_tempo() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        // Sem pontos `None`, mas 30 s de silêncio: não pode ligar.
        let pontos = [
            (t0, Some(50.0)),
            (t0 + s(1), Some(51.0)),
            (t0 + s(31), Some(52.0)),
            (t0 + s(32), Some(53.0)),
        ];
        let runs = history_runs(pontos, s(3));
        assert_eq!(runs.len(), 2);
    }

    #[test]
    fn historico_um_ponto_so_nao_vira_linha() {
        let t0 = Instant::now();
        let runs = history_runs([(t0, Some(50.0))], Duration::from_secs(3));
        assert!(runs.is_empty());
    }

    #[test]
    fn charging_sem_corrente_e_carga_parada() {
        let mut b = Battery {
            capacity_pct: Some(80),
            status: Some("Charging".into()),
            current_now_ua: Some(0),
            ..Battery::default()
        };
        assert_eq!(b.situacao(), "carga parada");
        assert!(b.parada_no_limite());

        // Longe dos 80% a carga está parada, mas não pelo limite.
        b.capacity_pct = Some(60);
        assert_eq!(b.situacao(), "carga parada");
        assert!(!b.parada_no_limite());

        // Com corrente, ou sem saber a corrente, vale o status.
        b.capacity_pct = Some(80);
        for i in [Some(1_500_000), None] {
            b.current_now_ua = i;
            assert_eq!(b.situacao(), "carregando");
            assert!(!b.parada_no_limite());
        }
    }

    #[test]
    fn full_com_corrente_ainda_nao_terminou() {
        let mut b = Battery {
            capacity_pct: Some(100),
            status: Some("Full".into()),
            current_now_ua: Some(1_753_000),
            ..Battery::default()
        };
        assert_eq!(b.situacao(), "terminando a carga");
        for i in [Some(0), None] {
            b.current_now_ua = i;
            assert_eq!(b.situacao(), "carga completa");
        }
    }

    #[test]
    fn leitura_local_nao_apaga_a_nvidia() {
        let mut u = UiState::default();
        u.local.nvidia.state = GpuState::Awake;
        u.local.nvidia.usage_pct = Some(42.0);
        u.set_local(Local {
            cpu_usage_pct: Some(7.0),
            ..Local::default()
        });
        assert_eq!(u.local.cpu_usage_pct, Some(7.0));
        assert_eq!(u.local.nvidia.state, GpuState::Awake);
        assert_eq!(u.local.nvidia.usage_pct, Some(42.0));
    }
}
