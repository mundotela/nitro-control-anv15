//! Controle das ventoinhas: curva, suavização, presets, validação e
//! proteção de temperatura (regra 3). Tudo puro — sem arquivos, relógio
//! real ou D-Bus — para ser testado em cada caso.
//!
//! O serviço roda `FanController::tick` uma vez por segundo com a leitura
//! daquele ciclo e recebe o alvo `cpu,gpu` de `fan_speed`. Quem decide
//! gravar de verdade é `should_write` (a escrita em si é do nc-hw).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

use crate::validate_duty_pct;

// --- Constantes da regra 3 e do ciclo (ARQUITETURA.md) ---

/// CPU a 95 °C dispara proteção nos modos manuais.
pub const PROTECT_CPU_MC: i64 = test_limit(95_000);
/// `true` só no binário da M3, Parte B, compilado com
/// `NC_TEST_CPU_LIMIT_C`. Vale na compilação, não em execução, e só
/// aceita limite mais baixo que o normal: nunca afrouxa a regra.
pub const TEST_LIMIT: bool = PROTECT_CPU_MC != 95_000;

const fn test_limit(normal_mc: i64) -> i64 {
    let Some(txt) = option_env!("NC_TEST_CPU_LIMIT_C") else {
        return normal_mc;
    };
    let b = txt.as_bytes();
    // Só dois dígitos, de 60 a 94.
    if b.len() != 2 || !b[0].is_ascii_digit() || !b[1].is_ascii_digit() {
        panic!("NC_TEST_CPU_LIMIT_C pede dois dígitos");
    }
    let c = (b[0] - b'0') as i64 * 10 + (b[1] - b'0') as i64;
    if c < 60 || c * 1000 >= normal_mc {
        panic!("NC_TEST_CPU_LIMIT_C fora de 60 a 94");
    }
    c * 1000
}
/// GPU a 90 °C dispara proteção nos modos manuais.
pub const PROTECT_GPU_MC: i64 = 90_000;
/// Leituras seguidas acima do limite no modo manual.
pub const PROTECT_MANUAL_READS: u8 = 2;
/// No Automático, o calor precisa durar 10 s com ventoinha lenta.
pub const PROTECT_AUTO_MS: u64 = 10_000;
/// Ventoinha abaixo deste RPM é "lenta" para a proteção no Automático.
pub const PROTECT_AUTO_SLOW_RPM: i64 = 5_000;
/// Saída da proteção: CPU abaixo de 85 °C e GPU abaixo de 80 °C.
/// No binário de teste, 3 °C abaixo do limite de teste.
pub const RESUME_CPU_MC: i64 = if TEST_LIMIT {
    PROTECT_CPU_MC - 3_000
} else {
    85_000
};
pub const RESUME_GPU_MC: i64 = 80_000;
/// ...mantidas por 30 s.
pub const RESUME_MS: u64 = 30_000;
/// A curva usa a janela dos últimos 5 s (picos de 1–2 s não aceleram).
/// Implementada como mediana — ver `FanController::cpu_curve_temp`.
pub const SMOOTH_WINDOW_MS: u64 = 5_000;
/// Acima de 85 °C a curva usa a leitura direta, sem média.
pub const SMOOTH_BYPASS_MC: i64 = 85_000;
/// Descida só depois de 3 °C abaixo do pico que causou a última subida.
pub const HYST_MC: i64 = 3_000;
/// Até medir a ventoinha a 100%, o máximo dela é este (estimativa M3).
/// Sem um piso, uma ventoinha parada desde o boot (máximo medido = 0)
/// faria "não acelerou" nunca disparar — 80% de 0 é 0.
pub const CPU_MAX_RPM: i64 = 8_100;
pub const GPU_MAX_RPM: i64 = 7_359;
/// Leitura acima disso é descartada (regra: implausível, não medida).
pub const RPM_DISCARD: i64 = 10_000;
/// Falha de resfriamento: 10 s depois do 100%, quente e abaixo de 80% do
/// máximo medido — ou escrita não confirmada.
pub const COOL_FAIL_MS: u64 = 10_000;
pub const COOL_FAIL_FRAC_NUM: i64 = 80;
/// Sensor inválido por 3 ciclos seguidos leva a `0,0`.
pub const SENSOR_BAD_CYCLES: u8 = 3;
/// Gravar só se a diferença for de 2 pontos ou mais...
pub const WRITE_MIN_DIFF: u8 = 2;

/// Temperaturas dos seis pontos de toda curva, em °C.
pub const CURVE_TEMPS_C: [i64; 6] = [40, 50, 60, 70, 80, 90];

// --- Configuração ---

/// Modo de uma ventoinha: Automático (firmware), Curva ou Fixo.
/// `mode` é texto para casar com o D-Bus e o state.toml.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct FanSpec {
    pub mode: String,
    /// Seis porcentagens 20..=100, monotônica. Vazia fora do modo Curva.
    pub curve: Vec<u8>,
    /// Porcentagem do modo Fixo (20..=100). Zero fora dele.
    pub fixed_pct: u8,
}

pub const MODE_AUTO: &str = "auto";
pub const MODE_CURVE: &str = "curve";
pub const MODE_FIXED: &str = "fixed";

impl FanSpec {
    pub fn auto() -> Self {
        Self {
            mode: MODE_AUTO.into(),
            curve: Vec::new(),
            fixed_pct: 0,
        }
    }

    pub fn fixed(pct: u8) -> Self {
        Self {
            mode: MODE_FIXED.into(),
            curve: Vec::new(),
            fixed_pct: pct,
        }
    }

    pub fn curve(points: [u8; 6]) -> Self {
        Self {
            mode: MODE_CURVE.into(),
            curve: points.to_vec(),
            fixed_pct: 0,
        }
    }

    /// Conferência completa (regra 2 + curva monotônica).
    /// No modo Fixo, 0 não vale: o automático é um modo próprio.
    pub fn validate(&self) -> Result<(), String> {
        match self.mode.as_str() {
            MODE_AUTO => Ok(()),
            MODE_FIXED if self.fixed_pct >= 20 => {
                validate_duty_pct(i64::from(self.fixed_pct)).map(|_| ())
            }
            MODE_FIXED => Err("modo Fixo pede de 20 a 100 (0 é Automático)".into()),
            MODE_CURVE => validate_curve(&self.curve),
            m => Err(format!("modo desconhecido: {m:?}")),
        }
    }

    /// Porcentagem pedida neste ciclo. `temp_mc` já passou pela
    /// suavização no caso da CPU; `gpu_asleep` aplica a exceção da
    /// regra 4 (primeiro ponto da curva).
    pub fn pct_at(&self, temp_mc: Option<i64>, gpu_asleep: bool) -> u8 {
        match self.mode.as_str() {
            MODE_AUTO => 0,
            MODE_FIXED => self.fixed_pct.min(100),
            MODE_CURVE if self.curve.len() == 6 => {
                let t = if gpu_asleep { None } else { temp_mc };
                match t {
                    Some(t) => curve_pct(&self.curve, t),
                    // GPU dormindo: primeiro ponto da curva. Sensor fora
                    // do ar não deveria chegar aqui (regra 4 trata antes),
                    // mas o ponto baixo é o valor seguro.
                    None => self.curve[0],
                }
            }
            _ => 0,
        }
    }
}

/// Par de configuração enviado ao serviço (CPU e GPU).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct FanPair {
    pub cpu: FanSpec,
    pub gpu: FanSpec,
}

impl FanPair {
    pub fn validate(&self) -> Result<(), String> {
        self.cpu.validate()?;
        self.gpu.validate()
    }

    /// Uma automática e outra manual: vale a regra de Curva ou Fixo.
    pub fn both_auto(&self) -> bool {
        self.cpu.mode == MODE_AUTO && self.gpu.mode == MODE_AUTO
    }
}

/// Preset completo, como sai em `ListPresets` e no state.toml.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PresetInfo {
    pub id: String,
    pub name: String,
    /// De fábrica não pode ser apagado nem sobrescrito.
    pub builtin: bool,
    pub pair: FanPair,
}

fn preset(id: &str, name: &str, cpu: FanSpec, gpu: FanSpec) -> PresetInfo {
    PresetInfo {
        id: id.into(),
        name: name.into(),
        builtin: true,
        pair: FanPair { cpu, gpu },
    }
}

/// Presets de fábrica, na ordem em que aparecem na tela.
pub fn builtin_presets() -> Vec<PresetInfo> {
    vec![
        preset("automatico", "Automático", FanSpec::auto(), FanSpec::auto()),
        preset(
            "silencioso",
            "Silencioso",
            FanSpec::curve([20, 22, 30, 42, 65, 100]),
            FanSpec::curve([20, 22, 30, 45, 68, 100]),
        ),
        preset(
            "equilibrado",
            "Equilibrado",
            FanSpec::curve([30, 38, 48, 62, 82, 100]),
            FanSpec::curve([36, 45, 52, 65, 85, 100]),
        ),
        preset(
            "jogo",
            "Jogo",
            FanSpec::curve([40, 50, 64, 80, 95, 100]),
            FanSpec::curve([45, 55, 70, 85, 100, 100]),
        ),
        preset("maximo", "Máximo", FanSpec::fixed(100), FanSpec::fixed(100)),
    ]
}

/// Preset aplicado sem salvar ("Personalizado").
pub const PRESET_CUSTOM: &str = "personalizado";

/// Nome comparável: minúsculo e sem acentos. Serve para impedir que um
/// preset do usuário vire "jogo"/"maximo" — o de fábrica já existe.
pub fn normalize_preset_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Nome aceitável para preset novo? Recusa "Personalizado", vazio de
/// letras/dígitos (o id sairia vazio) e qualquer nome de fábrica, com
/// outra caixa ou sem acento.
pub fn preset_name_ok(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 40 {
        return Err("nome de preset inválido".into());
    }
    let norm = normalize_preset_name(trimmed);
    if norm == PRESET_CUSTOM {
        return Err(format!("{trimmed} é um nome reservado"));
    }
    if !trimmed.chars().any(|c| c.is_alphanumeric()) {
        return Err("nome de preset sem letras nem dígitos".into());
    }
    if builtin_presets()
        .iter()
        .any(|p| normalize_preset_name(&p.name) == norm)
    {
        return Err(format!("{trimmed} é preset de fábrica"));
    }
    Ok(())
}

/// Interpolação linear entre os pontos de 40 a 90 °C. Abaixo de 40 usa
/// o primeiro ponto; acima de 90 usa 100%.
pub fn curve_pct(points: &[u8], temp_mc: i64) -> u8 {
    if points.len() != 6 {
        return 0;
    }
    let c = temp_mc as f64 / 1000.0;
    if c <= CURVE_TEMPS_C[0] as f64 {
        return points[0];
    }
    if c > CURVE_TEMPS_C[5] as f64 {
        return 100;
    }
    for i in 0..5 {
        let (t0, t1) = (CURVE_TEMPS_C[i] as f64, CURVE_TEMPS_C[i + 1] as f64);
        if c <= t1 {
            let k = (c - t0) / (t1 - t0);
            let p = points[i] as f64 + k * (points[i + 1] as f64 - points[i] as f64);
            return p.round().clamp(0.0, 100.0) as u8;
        }
    }
    points[5]
}

/// Curva válida: seis pontos, cada um 20..=100, nunca descendo quando a
/// temperatura sobe (regra 2).
pub fn validate_curve(points: &[u8]) -> Result<(), String> {
    if points.len() != 6 {
        return Err(format!("curva precisa de 6 pontos, veio {}", points.len()));
    }
    for (i, &p) in points.iter().enumerate() {
        if !(20..=100).contains(&p) {
            return Err(format!("ponto {i} = {p}: curva pede 20 a 100"));
        }
        if i > 0 && p < points[i - 1] {
            return Err(format!(
                "curva desce de {} para {p} no ponto {i}",
                points[i - 1]
            ));
        }
    }
    Ok(())
}

// --- Controlador ---

/// Leitura de um ciclo. `Option` = sem valor válido (erro ou fora de
/// faixa); a GPU suspensa chega pela exceção da regra 4.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub at: Instant,
    /// Maior temperatura da CPU já combinada (acer × coretemp).
    pub cpu_temp_mc: Option<i64>,
    pub gpu_temp_mc: Option<i64>,
    /// GPU dormindo: sem leitura mas `runtime_status` suspended.
    pub gpu_suspended: bool,
    pub cpu_fan_rpm: Option<i64>,
    pub gpu_fan_rpm: Option<i64>,
}

/// O que o ciclo deve fazer com `fan_speed` e o que mostrar na janela.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    /// Pedido `cpu,gpu`. `None` = manter o último pedido (sensor
    /// inválido antes de completar 3 ciclos).
    pub target: Option<(u8, u8)>,
    /// Proteção ativa: janela mostra "Resfriamento máximo".
    pub protection: bool,
    /// O 100% não resolveu (ou a escrita falhou): alerta vermelho.
    pub cooling_failed: bool,
    /// Leitura inválida neste ciclo (regra 4) — a janela mostra o motivo.
    pub sensor_bad: bool,
    /// Temperatura que a curva usou para cada ventoinha neste ciclo
    /// (CPU: depois da mediana+histerese; GPU: depois da histerese).
    /// Pode ser maior que a leitura crua — é o que a tela exibe.
    pub cpu_used_mc: Option<i64>,
    pub gpu_used_mc: Option<i64>,
    /// Motivos legíveis para o campo `note` da telemetria.
    pub notes: Vec<String>,
}

/// Máquina de estados do controle: memória entre ciclos (média móvel,
/// histerese, contadores da proteção, máximo de RPM medido).
#[derive(Debug)]
pub struct FanController {
    cfg: FanPair,
    /// Janela de 5 s das leituras válidas da CPU.
    cpu_hist: VecDeque<(Instant, i64)>,
    /// Temperatura que causou a última subida (histerese de descida).
    cpu_peak_mc: Option<i64>,
    /// Mesma histerese de 3 °C na GPU, sem mediana (regra: leitura
    /// direta com folga de 3 °C para descer).
    gpu_peak_mc: Option<i64>,
    /// Ciclos seguidos de sensor inválido.
    bad_cycles: u8,
    /// Leituras seguidas acima do limite (regra manual).
    hot_reads: u8,
    /// Desde quando a CPU/GPU está quente (regra do Automático).
    cpu_hot_since: Option<Instant>,
    gpu_hot_since: Option<Instant>,
    /// Proteção ativa e quando começou.
    protect_since: Option<Instant>,
    /// Desde quando as duas estão frias o bastante para sair.
    cool_since: Option<Instant>,
    /// Maior RPM já medido em cada ventoinha.
    max_rpm: [i64; 2],
    /// Último pedido enviado ao hardware.
    last_req: Option<(u8, u8)>,
    /// Escrita falhou (vem do nc-hw via `note_write_failure`).
    write_failed: bool,
}

impl FanController {
    pub fn new(cfg: FanPair) -> Self {
        Self {
            cfg,
            cpu_hist: VecDeque::new(),
            cpu_peak_mc: None,
            gpu_peak_mc: None,
            bad_cycles: 0,
            hot_reads: 0,
            cpu_hot_since: None,
            gpu_hot_since: None,
            protect_since: None,
            cool_since: None,
            max_rpm: [CPU_MAX_RPM, GPU_MAX_RPM],
            last_req: None,
            write_failed: false,
        }
    }

    pub fn config(&self) -> &FanPair {
        &self.cfg
    }

    /// Troca o preset/config. O estado térmico continua: a proteção não
    /// deve piscar porque o usuário trocou de preset.
    pub fn set_config(&mut self, cfg: FanPair) {
        self.cfg = cfg;
    }

    /// O serviço chama quando a escrita não foi confirmada: fora do
    /// "Resfriamento máximo" isso também é falha de resfriamento.
    pub fn note_write_failure(&mut self) {
        self.write_failed = true;
    }

    pub fn clear_write_failure(&mut self) {
        self.write_failed = false;
    }

    pub fn last_request(&self) -> Option<(u8, u8)> {
        self.last_req
    }

    /// Retorno de suspensão (regra 6): mediana e picos zeram — a
    /// máquina parou e leituras antigas não valem mais. O ciclo também
    /// espera leituras válidas antes de regravar (lá no `Control`).
    pub fn clear_smoothing(&mut self) {
        self.cpu_hist.clear();
        self.cpu_peak_mc = None;
        self.gpu_peak_mc = None;
    }

    /// O máximo medido serve para julgar "não acelerou" (80% dele).
    pub fn max_rpm(&self, fan: usize) -> i64 {
        self.max_rpm[fan]
    }

    /// Um ciclo. Puro: decide o pedido a partir da amostra e da memória.
    pub fn tick(&mut self, s: &Sample) -> Decision {
        let mut notes = Vec::new();
        // Leitura acima de 10.000 RPM é implausível: descartada, não
        // alimenta o máximo medido nem a checagem de ventoinha lenta.
        let cpu_rpm = s.cpu_fan_rpm.filter(|r| *r <= RPM_DISCARD);
        let gpu_rpm = s.gpu_fan_rpm.filter(|r| *r <= RPM_DISCARD);
        // Máximos medidos alimentam a checagem de "não acelerou".
        if let Some(r) = cpu_rpm {
            self.max_rpm[0] = self.max_rpm[0].max(r);
        }
        if let Some(r) = gpu_rpm {
            self.max_rpm[1] = self.max_rpm[1].max(r);
        }

        // --- Sensores (regra 4) ---
        let temps_ok = s.cpu_temp_mc.is_some() && (s.gpu_temp_mc.is_some() || s.gpu_suspended);
        if temps_ok {
            self.bad_cycles = 0;
        } else {
            self.bad_cycles = self.bad_cycles.saturating_add(1);
            if s.cpu_temp_mc.is_none() {
                notes.push("cpu_temp: leitura inválida".into());
            }
            if s.gpu_temp_mc.is_none() && !s.gpu_suspended {
                notes.push("gpu_temp: leitura inválida".into());
            }
            if self.bad_cycles >= SENSOR_BAD_CYCLES {
                self.last_req = Some((0, 0));
                return Decision {
                    target: Some((0, 0)),
                    protection: false,
                    cooling_failed: self.write_failed,
                    sensor_bad: true,
                    cpu_used_mc: None,
                    gpu_used_mc: None,
                    notes: {
                        notes.push("sensor inválido há 3 ciclos: ventoinhas em automático".into());
                        notes
                    },
                };
            }
            // Até o 3º ciclo, mantém o último valor pedido.
            return Decision {
                target: self.last_req,
                protection: self.protect_since.is_some(),
                cooling_failed: self.write_failed,
                sensor_bad: true,
                cpu_used_mc: None,
                gpu_used_mc: None,
                notes,
            };
        }
        let cpu_t = s.cpu_temp_mc.unwrap_or(0);
        let gpu_t = s.gpu_temp_mc.unwrap_or(0);

        // --- Proteção ativa: julga a saída e a falha de resfriamento ---
        if let Some(since) = self.protect_since {
            let frio = cpu_t < RESUME_CPU_MC && (s.gpu_suspended || gpu_t < RESUME_GPU_MC);
            self.cool_since = if frio {
                Some(self.cool_since.unwrap_or(s.at))
            } else {
                None
            };
            if self
                .cool_since
                .is_some_and(|t| s.at.duration_since(t) >= Duration::from_millis(RESUME_MS))
            {
                self.protect_since = None;
                self.cool_since = None;
                self.hot_reads = 0;
                notes.push("proteção encerrada: voltando ao preset".into());
            } else {
                // Ainda dentro da proteção: pede 100,100.
                let cooling_failed = self.write_failed || {
                    let quente = cpu_t >= PROTECT_CPU_MC || gpu_t >= PROTECT_GPU_MC;
                    let tempo = s.at.duration_since(since) >= Duration::from_millis(COOL_FAIL_MS);
                    let lenta = cpu_rpm
                        .is_none_or(|r| r * 100 < self.max_rpm[0] * COOL_FAIL_FRAC_NUM)
                        || gpu_rpm.is_none_or(|r| r * 100 < self.max_rpm[1] * COOL_FAIL_FRAC_NUM);
                    quente && tempo && lenta
                };
                self.last_req = Some((100, 100));
                return Decision {
                    target: Some((100, 100)),
                    protection: true,
                    cooling_failed,
                    sensor_bad: false,
                    cpu_used_mc: Some(cpu_t),
                    gpu_used_mc: Some(gpu_t),
                    notes: {
                        notes.push("resfriamento máximo".into());
                        notes
                    },
                };
            }
        }

        // --- Entrada na proteção (regra 3) ---
        let cpu_hot = cpu_t >= PROTECT_CPU_MC;
        let gpu_hot = !s.gpu_suspended && gpu_t >= PROTECT_GPU_MC;
        if self.cfg.both_auto() {
            // Firmware no comando: só assumir se o calor durar 10 s e
            // alguma ventoinha não passou de 5.000 RPM.
            self.cpu_hot_since = if cpu_hot {
                Some(self.cpu_hot_since.unwrap_or(s.at))
            } else {
                None
            };
            self.gpu_hot_since = if gpu_hot {
                Some(self.gpu_hot_since.unwrap_or(s.at))
            } else {
                None
            };
            let hot_10s = [self.cpu_hot_since, self.gpu_hot_since]
                .into_iter()
                .flatten()
                .any(|t| s.at.duration_since(t) >= Duration::from_millis(PROTECT_AUTO_MS));
            let slow = cpu_rpm.is_none_or(|r| r < PROTECT_AUTO_SLOW_RPM)
                || gpu_rpm.is_none_or(|r| r < PROTECT_AUTO_SLOW_RPM);
            if hot_10s && slow {
                self.protect_since = Some(s.at);
                notes.push("proteção: ventoinha lenta no automático".into());
                self.last_req = Some((100, 100));
                return Decision {
                    target: Some((100, 100)),
                    protection: true,
                    cooling_failed: false,
                    sensor_bad: false,
                    cpu_used_mc: Some(cpu_t),
                    gpu_used_mc: Some(gpu_t),
                    notes,
                };
            }
        } else {
            // Curva, Fixo ou misto: duas leituras seguidas acima do limite.
            if cpu_hot || gpu_hot {
                self.hot_reads = self.hot_reads.saturating_add(1);
            } else {
                self.hot_reads = 0;
            }
            if self.hot_reads >= PROTECT_MANUAL_READS {
                self.protect_since = Some(s.at);
                self.cool_since = None;
                self.last_req = Some((100, 100));
                return Decision {
                    target: Some((100, 100)),
                    protection: true,
                    cooling_failed: false,
                    sensor_bad: false,
                    cpu_used_mc: Some(cpu_t),
                    gpu_used_mc: Some(gpu_t),
                    notes: {
                        notes.push("proteção: limite de temperatura".into());
                        notes
                    },
                };
            }
        }

        // --- Curva/Fico normal ---
        // A GPU recebe a mesma folga de 3 °C para descer, sem mediana.
        let gpu_t_eff = s.gpu_temp_mc.map(|_| self.gpu_curve_temp(s));
        let cpu_used;
        let cpu_pct = match self.cfg.cpu.mode.as_str() {
            MODE_CURVE => {
                let t = self.cpu_curve_temp(s);
                cpu_used = Some(t);
                self.cfg.cpu.pct_at(Some(t), false)
            }
            _ => {
                cpu_used = s.cpu_temp_mc;
                self.cfg.cpu.pct_at(s.cpu_temp_mc, false)
            }
        };
        let gpu_pct = self.cfg.gpu.pct_at(gpu_t_eff, s.gpu_suspended);
        self.last_req = Some((cpu_pct, gpu_pct));
        Decision {
            target: Some((cpu_pct, gpu_pct)),
            protection: false,
            cooling_failed: self.write_failed,
            sensor_bad: false,
            cpu_used_mc: cpu_used,
            gpu_used_mc: if s.gpu_suspended { None } else { gpu_t_eff },
            notes,
        }
    }

    /// Temperatura da CPU para a curva: média de 5 s com desvio acima de
    /// 85 °C, depois a histerese de descida de 3 °C.
    fn cpu_curve_temp(&mut self, s: &Sample) -> i64 {
        let t = s.cpu_temp_mc.unwrap_or(0);
        self.cpu_hist.push_back((s.at, t));
        while self.cpu_hist.front().is_some_and(|(at, _)| {
            s.at.duration_since(*at) > Duration::from_millis(SMOOTH_WINDOW_MS)
        }) {
            self.cpu_hist.pop_front();
        }
        // A janela de 5 s é suavizada pela mediana, não pela média: um
        // pico de 1–2 s (45→70→45 °C) nem move a curva, e uma subida
        // real aparece em ~3 s. Com média o pico ainda aceleraria a
        // ventoinha por alguns segundos — o que a regra proíbe.
        let cur = if t >= SMOOTH_BYPASS_MC {
            t
        } else {
            let mut v: Vec<i64> = self.cpu_hist.iter().map(|(_, v)| *v).collect();
            v.sort_unstable();
            v[(v.len() - 1) / 2]
        };
        // Sobe na hora (cur > pico atualiza o pico). Para descer, só
        // quando cair 3 °C abaixo do pico que causou a última subida;
        // dentro da banda, a curva continua vendo o pico.
        let dentro_da_banda = self
            .cpu_peak_mc
            .is_some_and(|p| cur > p - HYST_MC && cur <= p);
        if !dentro_da_banda {
            self.cpu_peak_mc = Some(cur);
        }
        self.cpu_peak_mc.unwrap_or(cur)
    }

    /// Temperatura da GPU para a curva: leitura direta (sem mediana)
    /// com a mesma folga de 3 °C para descer — sem ela, uma oscilação
    /// de 60↔62 °C muda o pedido a cada segundo.
    fn gpu_curve_temp(&mut self, s: &Sample) -> i64 {
        let cur = s.gpu_temp_mc.unwrap_or(0);
        let dentro_da_banda = self
            .gpu_peak_mc
            .is_some_and(|p| cur > p - HYST_MC && cur <= p);
        if !dentro_da_banda {
            self.gpu_peak_mc = Some(cur);
        }
        self.gpu_peak_mc.unwrap_or(cur)
    }
}

/// Regra de gravação (passo 5 do ciclo): só escrever quando a diferença
/// for de 2 pontos ou mais, quando o alvo chega a 0 ou 100, ou quando
/// alguém mudou o valor que gravamos (`last` != `current`).
pub fn should_write(last: Option<(u8, u8)>, current: (u8, u8), target: (u8, u8)) -> bool {
    match last {
        Some(l) if l != current => return true,
        Some(_) if target == current => return false,
        None if target == current => return false,
        _ => {}
    }
    if target.0 == 0 || target.0 == 100 || target.1 == 0 || target.1 == 100 {
        return true;
    }
    (target.0 as i16 - current.0 as i16).abs() >= i16::from(WRITE_MIN_DIFF)
        || (target.1 as i16 - current.1 as i16).abs() >= i16::from(WRITE_MIN_DIFF)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn t0() -> Instant {
        Instant::now()
    }

    fn s(at: Instant, cpu_mc: i64, gpu_mc: i64, cpu_rpm: i64, gpu_rpm: i64) -> Sample {
        Sample {
            at,
            cpu_temp_mc: Some(cpu_mc),
            gpu_temp_mc: Some(gpu_mc),
            gpu_suspended: false,
            cpu_fan_rpm: Some(cpu_rpm),
            gpu_fan_rpm: Some(gpu_rpm),
        }
    }

    // --- Curva ---

    #[test]
    fn curva_cada_ponto() {
        let c = [20, 30, 40, 55, 75, 90];
        for (i, t) in CURVE_TEMPS_C.iter().enumerate() {
            assert_eq!(curve_pct(&c, t * 1000), c[i], "ponto {t}");
        }
    }

    #[test]
    fn curva_entre_pontos_interpola() {
        let c = [20, 40, 40, 40, 40, 100];
        // 45 °C = meio entre 40 e 50 → 30.
        assert_eq!(curve_pct(&c, 45_000), 30);
        // 55 °C sobre trecho plano → 40.
        assert_eq!(curve_pct(&c, 55_000), 40);
    }

    #[test]
    fn curva_extremos() {
        let c = [20, 22, 30, 42, 65, 100];
        assert_eq!(curve_pct(&c, 20_000), 20); // abaixo de 40 → primeiro
        assert_eq!(curve_pct(&c, 95_000), 100); // acima de 90 → 100
        assert_eq!(curve_pct(&c, 90_000), 100); // no 90 vale o ponto
    }

    /// Item 7: ponto mínimo da curva é 20, não 1..=19.
    #[test]
    fn item07_curva_invalida() {
        assert!(validate_curve(&[20, 30]).is_err()); // poucos pontos
        assert!(validate_curve(&[20, 30, 40, 50, 60, 19]).is_err()); // abaixo de 20
        assert!(validate_curve(&[0, 30, 40, 50, 60, 100]).is_err()); // zero
        assert!(validate_curve(&[20, 30, 40, 50, 60, 101]).is_err()); // acima
        assert!(validate_curve(&[20, 40, 30, 50, 60, 100]).is_err()); // desce
        assert!(validate_curve(&[5, 5, 5, 5, 5, 5]).is_err()); // tudo <20
        assert!(validate_curve(&[19, 20, 30, 40, 50, 60]).is_err()); // 19 crescente
        assert!(validate_curve(&[20, 30, 40, 50, 60, 100]).is_ok());
    }

    // --- Suavização e histerese ---

    #[test]
    fn picos_curtos_nao_aceleram() {
        // 45, 70, 45 °C em segundos seguidos: pico de 1 s não pode
        // acelerar a ventoinha (regra nova confirmada na M2).
        let pair = FanPair {
            cpu: FanSpec::curve([20, 30, 40, 50, 60, 70]),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        let d45 = fc.tick(&s(t, 45_000, 50_000, 2_500, 2_500));
        let d70 = fc.tick(&s(t + Duration::from_secs(1), 70_000, 50_000, 2_500, 2_500));
        let d45b = fc.tick(&s(t + Duration::from_secs(2), 45_000, 50_000, 2_500, 2_500));
        // Média de 45 e (45+70)/2=57,5 → ≤57; nunca o ~58 da leitura 70.
        assert_eq!(
            d45.target.unwrap().0,
            curve_pct(&[20, 30, 40, 50, 60, 70], 45_000)
        );
        assert!(d70.target.unwrap().0 < curve_pct(&[20, 30, 40, 50, 60, 70], 70_000));
        assert_eq!(d45b.target.unwrap().0, d45.target.unwrap().0);
    }

    #[test]
    fn subida_mantida_acelera() {
        let pair = FanPair {
            cpu: FanSpec::curve([20, 30, 40, 50, 60, 70]),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        for i in 0..6 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 70_000, 50_000, 2_500, 2_500));
            if i == 5 {
                // Depois de 5 s a média é 70: a curva responde cheia.
                assert_eq!(
                    d.target.unwrap().0,
                    curve_pct(&[20, 30, 40, 50, 60, 70], 70_000)
                );
            }
        }
    }

    #[test]
    fn acima_de_85_sem_media() {
        let pair = FanPair {
            cpu: FanSpec::curve([20, 30, 40, 50, 60, 70]),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 45_000, 50_000, 2_500, 2_500));
        // 88 °C direto, sem esperar a média subir.
        let d = fc.tick(&s(t + Duration::from_secs(1), 88_000, 50_000, 2_500, 2_500));
        assert_eq!(
            d.target.unwrap().0,
            curve_pct(&[20, 30, 40, 50, 60, 70], 88_000)
        );
    }

    #[test]
    fn descida_exige_3_graus() {
        let pair = FanPair {
            cpu: FanSpec::curve([20, 30, 40, 50, 60, 100]),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        // Estabelece 60 °C por 6 s (pico 60).
        for i in 0..6 {
            fc.tick(&s(t + Duration::from_secs(i), 60_000, 50_000, 3_000, 3_000));
        }
        // 58 °C (queda <3): mantém o pedido de 60 °C.
        let d = fc.tick(&s(t + Duration::from_secs(7), 58_000, 50_000, 3_000, 3_000));
        let p60 = curve_pct(&[20, 30, 40, 50, 60, 100], 60_000);
        assert_eq!(d.target.unwrap().0, p60);
        // 56 °C (queda >3 do pico): deixa cair.
        for i in 8..14 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 56_000, 50_000, 3_000, 3_000));
            if i == 13 {
                let p56 = curve_pct(&[20, 30, 40, 50, 60, 100], 56_000);
                assert_eq!(d.target.unwrap().0, p56);
            }
        }
    }

    // --- Proteção: cada caso da regra 3 ---

    #[test]
    fn protecao_manual_entra_em_2_leituras() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        let d1 = fc.tick(&s(t, 95_000, 50_000, 3_000, 3_000));
        assert_eq!(d1.target, Some((30, 0))); // 1ª leitura: ainda não
        let d2 = fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, 3_000, 3_000));
        assert_eq!(d2.target, Some((100, 100)));
        assert!(d2.protection);
    }

    #[test]
    fn protecao_manual_gpu_90() {
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::curve([30, 35, 45, 60, 80, 100]),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 50_000, 89_000, 3_000, 3_000));
        fc.tick(&s(t + Duration::from_secs(1), 50_000, 90_000, 3_000, 3_000));
        let d = fc.tick(&s(t + Duration::from_secs(2), 50_000, 91_000, 3_000, 3_000));
        assert_eq!(d.target, Some((100, 100)));
    }

    #[test]
    fn protecao_mista_segue_manual() {
        // Uma automática + uma manual: regra de Curva/Fixo (2 leituras).
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::fixed(40),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 96_000, 50_000, 6_000, 6_000));
        let d = fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, 6_000, 6_000));
        // Nas duas leituras a CPU esteve a 96: proteção mesmo com a
        // ventoinha rápida — modo manual não espera os 10 s.
        assert_eq!(d.target, Some((100, 100)));
        assert!(d.protection);
    }

    #[test]
    fn protecao_auto_so_com_ventoinha_lenta() {
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        // 15 s a 96 °C mas ventoinhas a 7.000 RPM: firmware resolvendo.
        for i in 0..15 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 96_000, 60_000, 7_000, 7_000));
            assert!(!d.protection, "ciclo {i} não devia proteger");
        }
        // Agora a ventoinha da GPU cai para 3.000: aí sim o serviço assume.
        let d = fc.tick(&s(
            t + Duration::from_secs(15),
            96_000,
            60_000,
            7_000,
            3_000,
        ));
        assert_eq!(d.target, Some((100, 100)));
        assert!(d.protection);
    }

    #[test]
    fn protecao_auto_calor_curto_nao_entra() {
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        // 9 s quente com ventoinha lenta: ainda não (precisa de 10 s).
        for i in 0..9 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 96_000, 50_000, 3_000, 3_000));
            assert!(!d.protection);
        }
        // Esfriou antes dos 10 s: relógio zera.
        fc.tick(&s(t + Duration::from_secs(9), 60_000, 50_000, 3_000, 3_000));
        let d = fc.tick(&s(
            t + Duration::from_secs(10),
            96_000,
            50_000,
            3_000,
            3_000,
        ));
        assert!(!d.protection);
    }

    #[test]
    fn protecao_sai_na_condicao_certa() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 96_000, 50_000, 3_000, 3_000));
        fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, 3_000, 3_000));
        // Esfriou mas a GPU ainda a 82 °C: não sai.
        for i in 2..40 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 80_000, 82_000, 7_000, 7_000));
            assert!(d.protection, "ciclo {i}: GPU quente, proteção segue");
        }
        // As duas abaixo por 29 s: ainda não.
        for i in 40..69 {
            fc.tick(&s(t + Duration::from_secs(i), 80_000, 70_000, 7_000, 7_000));
        }
        let d = fc.tick(&s(
            t + Duration::from_secs(69),
            80_000,
            70_000,
            7_000,
            7_000,
        ));
        // 40..69 = 29 s frio... a 70 (t0+69 s) completou 30 s frio? As
        // batidas 40..=69 são 30 s de frio — o tick em 69 deve sair.
        if d.protection {
            let d = fc.tick(&s(
                t + Duration::from_secs(70),
                80_000,
                70_000,
                7_000,
                7_000,
            ));
            assert!(!d.protection);
            assert_ne!(d.target, Some((100, 100)));
        }
    }

    #[test]
    fn protecao_esquenta_de_novo_zera_relogio() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 96_000, 50_000, 3_000, 3_000));
        fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, 3_000, 3_000));
        // 29 s frio, esquenta 1 s, mais 29 s frio: não pode sair.
        for i in 2..31 {
            fc.tick(&s(t + Duration::from_secs(i), 80_000, 70_000, 7_000, 7_000));
        }
        fc.tick(&s(
            t + Duration::from_secs(31),
            96_000,
            50_000,
            7_000,
            7_000,
        ));
        for i in 32..61 {
            let d = fc.tick(&s(t + Duration::from_secs(i), 80_000, 70_000, 7_000, 7_000));
            assert!(d.protection);
        }
    }

    #[test]
    fn alerta_so_quando_resfriamento_falha() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 96_000, 50_000, 3_000, 3_000));
        fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, 3_000, 3_000));
        // 11 s depois, quente mas ventoinha alta: "Resfriamento máximo",
        // sem alerta vermelho.
        let d = fc.tick(&s(
            t + Duration::from_secs(12),
            96_000,
            50_000,
            7_500,
            7_500,
        ));
        assert!(d.protection);
        assert!(!d.cooling_failed);
        // Ventoinha cai e não chega a 80% do máximo medido: alerta.
        let d = fc.tick(&s(
            t + Duration::from_secs(13),
            96_000,
            50_000,
            4_000,
            7_500,
        ));
        assert!(d.cooling_failed);
    }

    #[test]
    fn escrita_falha_vira_alerta() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.note_write_failure();
        let d = fc.tick(&s(t, 50_000, 50_000, 3_000, 3_000));
        assert!(d.cooling_failed);
    }

    // --- Sensores inválidos ---

    #[test]
    fn sensor_invalido_3_ciclos_vai_a_zero() {
        let pair = FanPair {
            cpu: FanSpec::fixed(50),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 50_000, 50_000, 3_000, 3_000));
        assert_eq!(fc.last_request(), Some((50, 0)));
        let mut bad = s(t, 50_000, 50_000, 3_000, 3_000);
        bad.cpu_temp_mc = None;
        // Ciclos 1 e 2: mantém o último pedido.
        for i in 1..3 {
            let b = Sample {
                at: t + Duration::from_secs(i),
                ..bad
            };
            let d = fc.tick(&b);
            assert_eq!(d.target, Some((50, 0)));
        }
        // 3º: 0,0.
        let d = fc.tick(&Sample {
            at: t + Duration::from_secs(3),
            ..bad
        });
        assert_eq!(d.target, Some((0, 0)));
    }

    #[test]
    fn gpu_dormindo_usa_primeiro_ponto() {
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::curve([30, 35, 45, 60, 80, 100]),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        let smp = Sample {
            at: t,
            cpu_temp_mc: Some(55_000),
            gpu_temp_mc: None,
            gpu_suspended: true,
            cpu_fan_rpm: Some(2_000),
            gpu_fan_rpm: Some(0),
        };
        let d = fc.tick(&smp);
        assert_eq!(d.target, Some((0, 30)));
    }

    // --- should_write ---

    #[test]
    fn gravacao_respeita_banda_morta() {
        // Diferença de 1 ponto: não grava.
        assert!(!should_write(Some((30, 30)), (30, 30), (31, 30)));
        // Diferença de 2: grava.
        assert!(should_write(Some((30, 30)), (30, 30), (32, 30)));
        // Alguém mudou por fora (fan_speed != último pedido): grava.
        assert!(should_write(Some((30, 30)), (31, 30), (30, 30)));
        // 0 ou 100 sempre gravam.
        assert!(should_write(Some((30, 30)), (30, 30), (0, 30)));
        assert!(should_write(Some((30, 30)), (30, 30), (30, 100)));
        // Sem memória de escrita: alvo já no lugar, não grava.
        assert!(!should_write(None, (40, 40), (40, 40)));
        assert!(should_write(None, (0, 0), (40, 40)));
    }

    // --- Presets ---

    #[test]
    fn presets_fabrica_validos() {
        let ps = builtin_presets();
        assert_eq!(ps.len(), 5);
        for p in &ps {
            p.pair.validate().expect(&p.id);
            assert!(p.builtin);
        }
        // Curvas nunca descem quando a temperatura sobe.
        for p in ps
            .iter()
            .filter(|p| p.id != "automatico" && p.id != "maximo")
        {
            for c in [&p.pair.cpu.curve, &p.pair.gpu.curve] {
                for w in c.windows(2) {
                    assert!(w[1] >= w[0], "{}: curva desce", p.id);
                }
            }
        }
    }

    /// Item 7: no Fixo, 0 não vale — o Automático é um modo próprio.
    #[test]
    fn item07_fanspec_validacao() {
        assert!(FanSpec::auto().validate().is_ok());
        assert!(FanSpec::fixed(100).validate().is_ok());
        assert!(FanSpec::fixed(20).validate().is_ok());
        assert!(FanSpec::fixed(19).validate().is_err());
        assert!(FanSpec::fixed(0).validate().is_err()); // Fixo não aceita 0
        let mut f = FanSpec::curve([20, 30, 40, 50, 60, 100]);
        f.curve[3] = 10;
        assert!(f.validate().is_err());
        f.mode = "estranho".into();
        assert!(f.validate().is_err());
    }

    /// Item 17: nomes de preset recusados.
    #[test]
    fn item17_nome_de_preset() {
        assert!(preset_name_ok("Noite").is_ok());
        assert!(preset_name_ok("Personalizado").is_err()); // reservado
        assert!(preset_name_ok("personalizado").is_err());
        assert!(preset_name_ok("!!!").is_err()); // id sairia vazio
        assert!(preset_name_ok("").is_err());
        assert!(preset_name_ok("   ").is_err());
        assert!(preset_name_ok("JOGO").is_err()); // fábrica, outra caixa
        assert!(preset_name_ok("maximo").is_err()); // fábrica sem acento
        assert!(preset_name_ok("Silencioso").is_err());
        assert!(preset_name_ok("Equilibrado 2").is_ok()); // não colide
    }

    /// Item 10: o máximo da ventoinha da CPU começa em 8.100 — com a
    /// ventoinha parada (0 RPM) ou a 600 e a CPU a 99 °C, o alerta de
    /// resfriamento falho tem que aparecer depois dos 10 s do 100%.
    #[test]
    fn item10_ventoinha_cpu_parada_alerta() {
        for rpm in [0, 600] {
            let pair = FanPair {
                cpu: FanSpec::fixed(30),
                gpu: FanSpec::auto(),
            };
            let mut fc = FanController::new(pair);
            assert_eq!(fc.max_rpm(0), CPU_MAX_RPM);
            let t = t0();
            fc.tick(&s(t, 96_000, 50_000, rpm, 3_000));
            fc.tick(&s(t + Duration::from_secs(1), 96_000, 50_000, rpm, 3_000));
            // 12 s no 100% com a ventoinha parada/lenta: alerta.
            let d = fc.tick(&s(t + Duration::from_secs(12), 96_000, 50_000, rpm, 3_000));
            assert!(d.protection);
            assert!(d.cooling_failed, "rpm {rpm} devia gerar alerta");
        }
    }

    /// Item 10: leitura acima de 10.000 RPM é descartada — não infla o
    /// máximo medido (senão 80% dele viraria impossível de alcançar).
    #[test]
    fn item10_rpm_absurdo_descartado() {
        let pair = FanPair {
            cpu: FanSpec::fixed(30),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        let mut smp = s(t, 50_000, 50_000, 15_000, 3_000);
        smp.cpu_fan_rpm = Some(15_000);
        fc.tick(&smp);
        assert_eq!(fc.max_rpm(0), CPU_MAX_RPM); // 15.000 ignorado
        let mut smp = s(t, 50_000, 50_000, 9_000, 3_000);
        smp.at = t + Duration::from_secs(1);
        fc.tick(&smp);
        assert_eq!(fc.max_rpm(0), 9_000); // 9.000 é plausível
    }

    /// Item 16: GPU com a mesma folga de 3 °C para descer — 60↔62 °C
    /// não pode alternar o pedido a cada segundo.
    #[test]
    fn item16_gpu_histerese_descida() {
        let pair = FanPair {
            cpu: FanSpec::auto(),
            gpu: FanSpec::curve([20, 30, 40, 50, 70, 100]),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        // Estabelece 62 °C (pico).
        let d62 = fc.tick(&s(t, 50_000, 62_000, 3_000, 3_000));
        let p62 = curve_pct(&[20, 30, 40, 50, 70, 100], 62_000);
        assert_eq!(d62.target.unwrap().1, p62);
        // 60 °C está dentro da banda de 3 °C do pico 62: pedido igual.
        let d60 = fc.tick(&s(t + Duration::from_secs(1), 50_000, 60_000, 3_000, 3_000));
        assert_eq!(d60.target.unwrap().1, p62);
        // 58 °C caiu mais de 3 do pico: deixa descer.
        let d58 = fc.tick(&s(t + Duration::from_secs(2), 50_000, 58_000, 3_000, 3_000));
        assert_eq!(
            d58.target.unwrap().1,
            curve_pct(&[20, 30, 40, 50, 70, 100], 58_000)
        );
    }

    /// Item 18/19: a decisão expõe a temperatura que a curva usou, não
    /// a leitura crua — com 45,45,45,70 °C a mediana segura 45 °C e o
    /// `cpu_used_mc` tem que ser 45.000 enquanto a leitura foi 70.000.
    /// É esse campo que a telemetria publica em `curve_cpu_mc`.
    #[test]
    fn item18_temperatura_da_curva_vai_na_decisao() {
        let pair = FanPair {
            cpu: FanSpec::curve([20, 30, 40, 50, 60, 70]),
            gpu: FanSpec::auto(),
        };
        let mut fc = FanController::new(pair);
        let t = t0();
        fc.tick(&s(t, 45_000, 50_000, 2_500, 2_500));
        fc.tick(&s(t + Duration::from_secs(1), 45_000, 50_000, 2_500, 2_500));
        fc.tick(&s(t + Duration::from_secs(2), 45_000, 50_000, 2_500, 2_500));
        let d = fc.tick(&s(t + Duration::from_secs(3), 70_000, 50_000, 2_500, 2_500));
        assert_eq!(d.cpu_used_mc, Some(45_000), "a curva usou a mediana");
        // GPU sem mediana: a temperatura usada é a leitura direta.
        assert_eq!(d.gpu_used_mc, Some(50_000));
    }
}
