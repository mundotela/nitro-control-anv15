//! Bateria, teclado e perfil (M4): leituras, gravações e as regras de
//! "Bateria, teclado e perfil" do ARQUITETURA.md. Vive dentro do
//! `Control` — sob o mesmo lock, para uma troca de perfil nunca cruzar
//! com uma gravação de ventoinha nem com a suspensão (item 9).
//!
//! Cadência das leituras (regra 4): ao iniciar, depois de cada
//! gravação, na volta da suspensão e na troca de fonte;
//! `battery_limiter` e `usb_charging` também a cada 5 minutos e
//! `battery_calibration` a cada 60 s enquanto uma calibração durar.
//! Cada leitura gera linha no log do kernel (armadilha 10) — nenhuma
//! sai do ciclo por segundo.

use std::time::{Duration, Instant};

use nc_core::{DevNum, Devices};
use nc_hw::SysfsHw;
use nc_hw::write::DevWrite;

/// Limite/USB relembrados a cada 5 minutos (regra 4).
const SLOW_READ: Duration = Duration::from_secs(300);
/// Durante a calibração, o arquivo é conferido a cada 60 s.
const CALIB_READ: Duration = Duration::from_secs(60);
/// Fim por carga (suposição anotada): descarregou abaixo de 15% e
/// voltou a 100% por 10 minutos seguidos → o serviço grava 0.
const CALIB_FULL_HOLD: Duration = Duration::from_secs(600);

/// Estado dos dispositivos M4 — guardado no `Control`.
pub struct DevState {
    pub battery_limit: Option<bool>,
    /// `Some(-1)` = o driver leu "-1" (valor desconhecido).
    pub usb_charging: Option<i64>,
    pub keyboard_timeout: Option<bool>,
    /// O que o arquivo diz — não memória do serviço.
    pub calibrating: Option<bool>,
    pub profile: Option<String>,
    pub allowed_profiles: Vec<String>,
    /// Fonte lida na última checagem de perfil: Some(true)=tomada.
    pub on_ac: Option<bool>,
    /// Motivos de valores desconhecidos na última leitura.
    reasons: Vec<String>,
    /// Última releitura de limite/USB (5 min).
    last_slow: Option<Instant>,
    /// Última leitura do arquivo de calibração (60 s em andamento).
    last_calib: Option<Instant>,
    /// Relê tudo no próximo ciclo: início, volta de suspensão e
    /// troca de fonte (regra 4).
    refresh_all: bool,
    /// Reaplicação de escolhas guardadas pendente (início e volta de
    /// suspensão): roda uma vez por evento e não insiste.
    reapply_pending: bool,
    /// Fim por carga: já viu <15% / instante em que chegou a 100%.
    saw_discharge: bool,
    full_since: Option<Instant>,
    /// Última situação conhecida da calibração no ciclo anterior: o fim
    /// é percebido por qualquer caminho (driver, carga ou "Parar").
    prev_calib: Option<bool>,
}

impl DevState {
    pub fn new() -> Self {
        Self {
            battery_limit: None,
            usb_charging: None,
            keyboard_timeout: None,
            calibrating: None,
            profile: None,
            allowed_profiles: Vec::new(),
            on_ac: None,
            reasons: Vec::new(),
            last_slow: None,
            last_calib: None,
            refresh_all: true,
            reapply_pending: true,
            saw_discharge: false,
            full_since: None,
            prev_calib: None,
        }
    }

    /// Relê tudo no próximo ciclo: depois de cada gravação M4 e na
    /// troca de fonte (regra 4). Não reaplica escolhas — uma gravação
    /// acabou de definir o estado.
    pub fn refresh_reads(&mut self) {
        self.refresh_all = true;
    }

    /// Volta de suspensão: relê tudo e reaplica as escolhas guardadas
    /// (regra 5 — uma vez por evento, sem insistir).
    pub fn refresh_due(&mut self) {
        self.refresh_all = true;
        self.reapply_pending = true;
    }

    /// `GetDevices`: publica o que foi lido, com o motivo de cada
    /// valor desconhecido.
    pub fn snapshot(&self) -> Devices {
        // Motivo publicado é a frase do DESIGN — o detalhe técnico
        // (caminho, erro) fica em `self.reasons`, que vai ao journal.
        let reason = |_: &str| "Não foi possível ler".to_string();
        Devices {
            battery_limit: match self.battery_limit {
                Some(v) => DevNum::known(v as i64),
                None => DevNum::unknown(reason("battery_limiter")),
            },
            usb_charging: match self.usb_charging {
                Some(v) if v >= 0 => DevNum::known(v),
                _ => DevNum::unknown(reason("usb_charging")),
            },
            keyboard_timeout: match self.keyboard_timeout {
                Some(v) => DevNum::known(v as i64),
                None => DevNum::unknown(reason("backlight_timeout")),
            },
            calibrating: match self.calibrating {
                Some(v) => DevNum::known(v as i64),
                None => DevNum::unknown(reason("battery_calibration")),
            },
            profile: self.profile.clone().unwrap_or_default(),
            profile_reason: if self.profile.is_some() {
                String::new()
            } else {
                reason("platform_profile")
            },
            allowed_profiles: self.allowed_profiles.clone(),
            power_source: match self.on_ac {
                Some(true) => "ac".into(),
                Some(false) => "battery".into(),
                None => "unknown".into(),
            },
        }
    }

    /// Frase resumida para a chave de mudança de estado.
    pub fn key(&self) -> String {
        format!(
            "lim={:?} usb={:?} kbd={:?} cal={:?} prof={:?}",
            self.battery_limit,
            self.usb_charging,
            self.keyboard_timeout,
            self.calibrating,
            self.profile
        )
    }

    /// Uma leitura de cada arquivo, com o motivo em `reasons`.
    /// Quem controla a cadência é `devices_tick`.
    fn read_all(&mut self, hw: &SysfsHw) {
        self.reasons.clear();
        self.battery_limit = match hw.battery_limiter() {
            Ok(v) => Some(v),
            Err(e) => {
                self.reasons.push(format!("battery_limiter: {e}"));
                None
            }
        };
        self.usb_charging = match hw.usb_charging() {
            Ok(v) => Some(v),
            Err(e) => {
                self.reasons.push(format!("usb_charging: {e}"));
                None
            }
        };
        self.keyboard_timeout = match hw.backlight_timeout() {
            Ok(v) => Some(v),
            Err(e) => {
                self.reasons.push(format!("backlight_timeout: {e}"));
                None
            }
        };
        self.calibrating = match hw.battery_calibration() {
            Ok(v) => Some(v),
            Err(e) => {
                self.reasons.push(format!("battery_calibration: {e}"));
                None
            }
        };
        self.profile = match hw.platform_profile() {
            Ok(v) => Some(v),
            Err(e) => {
                self.reasons.push(format!("platform_profile: {e}"));
                None
            }
        };
        self.refresh_profile_lists(hw);
    }

    /// Só o que a regra 4 manda reler a cada 5 minutos: limite e USB.
    /// O tempo do teclado e a calibração ficam de fora (armadilha 10).
    fn read_slow(&mut self, hw: &SysfsHw) {
        self.battery_limit = hw.battery_limiter().ok();
        self.usb_charging = hw.usb_charging().ok();
    }

    /// Cruzamento lista do driver × fonte, com a fonte lida na hora
    /// (sem cache — a tomada pode ter saído no meio).
    fn refresh_profile_lists(&mut self, hw: &SysfsHw) {
        self.on_ac = hw.ac_online().ok();
        self.allowed_profiles = hw
            .profile_choices()
            .map(|c| nc_core::allowed_profiles(&c, self.on_ac))
            .unwrap_or_default();
    }

    /// Só o arquivo de calibração (60 s em andamento).
    fn read_calib(&mut self, hw: &SysfsHw) {
        match hw.battery_calibration() {
            Ok(v) => self.calibrating = Some(v),
            Err(e) => {
                self.reasons
                    .retain(|r| !r.starts_with("battery_calibration"));
                self.reasons.push(format!("battery_calibration: {e}"));
                self.calibrating = None;
            }
        }
    }
}

/// Um ciclo de dispositivos. `event_refresh` = voltou da suspensão ou
/// a fonte/perfil mudou por fora. `saved` = escolhas do `state.toml`.
/// `can_write` = regra 8 (DAMX). Devolve notas para o journal.
pub fn devices_tick(
    d: &mut DevState,
    hw: &SysfsHw,
    saved: &nc_core::Options,
    can_write: bool,
    now: Instant,
    event_refresh: bool,
) -> Vec<String> {
    let mut notes = Vec::new();
    let slow_due = d
        .last_slow
        .is_none_or(|t| now.duration_since(t) >= SLOW_READ);
    if d.refresh_all || event_refresh {
        d.read_all(hw);
        d.last_slow = Some(now);
        d.last_calib = Some(now);
        d.refresh_all = false;
        for r in &d.reasons {
            notes.push(format!("leitura: {r}"));
        }
    } else if slow_due {
        d.read_slow(hw);
        d.last_slow = Some(now);
    } else if d.calibrating == Some(true)
        && d.last_calib
            .is_none_or(|t| now.duration_since(t) >= CALIB_READ)
    {
        d.read_calib(hw);
        d.last_calib = Some(now);
        // A conferência de carga acompanha a mesma cadência de 60 s —
        // ler `capacity` a cada ciclo inundaria o log do kernel.
        finish_by_charge(d, hw, now, can_write, &mut notes);
    }

    // Reaplicação uma vez por evento (início / volta de suspensão):
    // escolha guardada diferente do lido grava UMA vez e registra;
    // se não pegar, avisa e não insiste (regra 5).
    if d.reapply_pending && !event_refresh && can_write {
        d.reapply_pending = false;
        notes.extend(reapply_saved(d, hw, saved));
    }

    // Fim da calibração, por qualquer caminho: o arquivo voltou a 0
    // sozinho, o ciclo de carga se completou ou alguém pediu "Parar".
    if d.prev_calib == Some(true) && d.calibrating == Some(false) {
        notes.push("calibração terminada".into());
        d.saw_discharge = false;
        d.full_since = None;
        // O firmware pode ter mexido no limite: relê antes de comparar.
        d.battery_limit = hw.battery_limiter().ok();
        if let Some(lim) = saved.battery_limit
            && can_write
            && d.battery_limit != Some(lim)
        {
            match hw.set_battery_limit(lim) {
                DevWrite::Confirmed => {
                    notes.push(format!("limite devolvido após a calibração: {lim}"));
                    d.battery_limit = Some(lim);
                }
                DevWrite::Failed(m) => notes.push(format!("limite pós-calibração: {m}")),
            }
        }
    }
    if d.calibrating.is_some() {
        d.prev_calib = d.calibrating;
    }
    notes
}

/// Início e volta de suspensão: aplica as escolhas guardadas que
/// divergem do hardware — uma vez cada uma. `!can_write` (DAMX) já
/// foi barrado pelo chamador.
fn reapply_saved(d: &mut DevState, hw: &SysfsHw, saved: &nc_core::Options) -> Vec<String> {
    let mut notes = Vec::new();
    // Durante uma calibração o limite não muda, nem pela reaplicação: o
    // fim dela confere o valor guardado.
    if let Some(want) = saved.battery_limit
        && d.battery_limit != Some(want)
        && d.calibrating != Some(true)
    {
        match hw.set_battery_limit(want) {
            DevWrite::Confirmed => {
                notes.push(format!("limite de bateria reaplicado: {want}"));
                d.battery_limit = Some(want);
            }
            DevWrite::Failed(m) => notes.push(format!("limite guardado não reaplicou: {m}")),
        }
    }
    if let Some(want) = saved.usb_charging
        && d.usb_charging != Some(want)
    {
        match hw.set_usb_charging(want) {
            DevWrite::Confirmed => {
                notes.push(format!("carga USB reaplicada: {want}"));
                d.usb_charging = Some(want);
            }
            DevWrite::Failed(m) => notes.push(format!("carga USB guardada não reaplicou: {m}")),
        }
    }
    if let Some(want) = saved.keyboard_timeout
        && d.keyboard_timeout != Some(want)
    {
        match hw.set_backlight_timeout(want) {
            DevWrite::Confirmed => {
                notes.push(format!("tempo do teclado reaplicado: {want}"));
                d.keyboard_timeout = Some(want);
            }
            DevWrite::Failed(m) => {
                notes.push(format!("tempo do teclado guardado não reaplicou: {m}"))
            }
        }
    }
    notes
}

/// Fim por carga (armadilha 7 — suposição): viu carga <15% e depois
/// 100% por 10 minutos → grava 0. Se o arquivo zerar sozinho, quem
/// nota é o `devices_tick`.
fn finish_by_charge(
    d: &mut DevState,
    hw: &SysfsHw,
    now: Instant,
    can_write: bool,
    notes: &mut Vec<String>,
) {
    if !can_write {
        return;
    }
    let cap = hw.battery_capacity_pct().ok();
    if let Some(c) = cap {
        if c < 15 {
            d.saw_discharge = true;
            d.full_since = None;
        } else if c >= 100 && d.saw_discharge {
            let since = d.full_since.get_or_insert(now);
            if now.duration_since(*since) >= CALIB_FULL_HOLD {
                match hw.set_battery_calibration(false) {
                    DevWrite::Confirmed => {
                        notes.push(
                            "calibração concluída (carga completa após descarga); gravado 0".into(),
                        );
                        d.calibrating = Some(false);
                    }
                    DevWrite::Failed(m) => {
                        notes.push(format!("fim da calibração: 0 não confirmado: {m}"));
                    }
                }
                d.saw_discharge = false;
                d.full_since = None;
            }
        } else {
            d.full_since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Árvore falsa completa da M4: nitro_sense, perfil do firmware,
    /// ACAD e BAT1.
    struct FakeDev {
        dir: PathBuf,
    }

    impl FakeDev {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-dev-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            let ns = dir.join(nc_hw::NITRO_SENSE_REL);
            fs::create_dir_all(&ns).expect("ns");
            fs::write(ns.join("version"), "25.701\n").expect("version");
            fs::write(ns.join("fan_speed"), "0,0\n").expect("fan_speed");
            fs::write(ns.join("battery_limiter"), "0\n").expect("lim");
            fs::write(ns.join("battery_calibration"), "0\n").expect("cal");
            fs::write(ns.join("usb_charging"), "-1\n").expect("usb");
            fs::write(ns.join("backlight_timeout"), "0\n").expect("kbd");
            let acpi = dir.join("sys/firmware/acpi");
            fs::create_dir_all(&acpi).expect("acpi");
            fs::write(acpi.join("platform_profile"), "balanced\n").expect("prof");
            fs::write(
                acpi.join("platform_profile_choices"),
                "low-power quiet balanced balanced-performance\n",
            )
            .expect("choices");
            let ps = dir.join("sys/class/power_supply");
            fs::create_dir_all(ps.join("ACAD")).expect("ACAD");
            fs::write(ps.join("ACAD/online"), "1\n").expect("online");
            fs::create_dir_all(ps.join("BAT1")).expect("BAT1");
            fs::write(ps.join("BAT1/capacity"), "60\n").expect("cap");
            fs::write(ps.join("BAT1/status"), "Discharging\n").expect("status");
            Self { dir }
        }

        fn hw(&self) -> SysfsHw {
            SysfsHw::new(std::fs::canonicalize(&self.dir).expect("canon"))
        }

        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.dir.join(rel)).expect("lê")
        }

        fn write(&self, rel: &str, v: &str) {
            fs::write(self.dir.join(rel), v).expect("escreve");
        }

        fn ns(&self, nome: &str) -> String {
            format!("{}/{}", nc_hw::NITRO_SENSE_REL, nome)
        }
    }

    impl Drop for FakeDev {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn opts() -> nc_core::Options {
        nc_core::Options::default()
    }

    /// Um ciclo de dispositivos com os padrões do teste.
    fn tick(d: &mut DevState, hw: &SysfsHw, o: &nc_core::Options, now: Instant) -> Vec<String> {
        devices_tick(d, hw, o, true, now, false)
    }

    /// Leitura de partida: tudo publicado, com o "-1" da USB como
    /// desconhecido e os quatro perfis permitidos na tomada.
    #[test]
    fn m4_leitura_publica_valores_e_desconhecidos() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut d = DevState::new();
        tick(&mut d, &hw, &opts(), Instant::now());
        let s = d.snapshot();
        assert_eq!(s.battery_limit, DevNum::known(0));
        assert!(!s.usb_charging.known, "-1 tinha que virar desconhecido");
        assert!(!s.usb_charging.reason.is_empty());
        assert_eq!(s.keyboard_timeout, DevNum::known(0));
        assert_eq!(s.calibrating, DevNum::known(0));
        assert_eq!(s.profile, "balanced");
        assert_eq!(s.power_source, "ac");
        assert_eq!(s.allowed_profiles.len(), 4);
    }

    /// Reinício: escolha guardada diferente do lido grava UMA vez;
    /// igual, não grava (arquivo 0444 prova que nem tentou); mudança
    /// externa durante o uso não é desfeita (regras 5 e 6).
    #[test]
    fn m4_reaplicacao_uma_vez_e_mudanca_externa_fica() {
        let f = FakeDev::new();
        let hw = f.hw();
        // Guardado igual ao lido: não grava — prova: arquivo só de
        // leitura, qualquer tentativa viraria erro no journal.
        let mut o = opts();
        o.battery_limit = Some(false);
        let mut d = DevState::new();
        let lim = f.dir.join(f.ns("battery_limiter"));
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&lim).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&lim, perm).expect("p");
        let notes = tick(&mut d, &hw, &o, Instant::now());
        assert!(notes.is_empty(), "valor igual tentou gravar: {notes:?}");
        let mut perm = fs::metadata(&lim).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&lim, perm).expect("p");

        // Guardado diferente: grava uma vez e registra.
        let mut o = opts();
        o.battery_limit = Some(true);
        let mut d = DevState::new();
        let notes = tick(&mut d, &hw, &o, Instant::now());
        assert_eq!(f.read(&f.ns("battery_limiter")), "1\n");
        assert!(notes.iter().any(|n| n.contains("reaplicado")));
        // A reaplicação já foi consumida: nem roda de novo.
        let notes = tick(&mut d, &hw, &o, Instant::now() + Duration::from_secs(1));
        assert!(notes.is_empty(), "reaplicação rodou duas vezes: {notes:?}");

        // Mudança por fora durante o uso: aparece e não é desfeita.
        f.write(&f.ns("battery_limiter"), "0\n");
        devices_tick(&mut d, &hw, &o, true, Instant::now(), true);
        assert_eq!(f.read(&f.ns("battery_limiter")), "0\n");
        assert_eq!(d.battery_limit, Some(false));
    }

    /// Recusa do driver: gravação que não pega não vira sucesso e o
    /// valor real é publicado (regra 2 / armadilha 11).
    #[test]
    fn m4_recusa_do_driver_publica_o_real() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut c = crate::control::Control::from_state(&nc_core::ServiceState::default(), false);
        let mut d_first = DevState::new();
        tick(&mut d_first, &hw, &opts(), Instant::now());
        c.dev = d_first;
        let lim = f.dir.join(f.ns("battery_limiter"));
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&lim).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&lim, perm).expect("p");
        let e = c.set_battery_limit(&hw, true).unwrap_err();
        assert!(!e.contains("/sys"), "caminho técnico na mensagem: {e}");
        // O valor publicado é o do hardware, não o pedido.
        tick(&mut c.dev, &hw, &opts(), Instant::now());
        assert_eq!(c.dev.snapshot().battery_limit, DevNum::known(0));
        let mut perm = fs::metadata(&lim).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&lim, perm).expect("p");
    }

    /// Calibração: só na tomada, com bateria, sem outra em andamento;
    /// limite recusado enquanto roda; parar grava 0; visível após
    /// reinício do serviço; o serviço nunca começa sozinho.
    #[test]
    fn m4_calibracao_regras_basicas() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut c = crate::control::Control::from_state(&nc_core::ServiceState::default(), false);
        tick(&mut c.dev, &hw, &opts(), Instant::now());

        // Na bateria: recusado.
        f.write("sys/class/power_supply/ACAD/online", "0\n");
        let e = c.start_calibration(&hw).unwrap_err();
        assert!(e.contains("tomada"), "motivo: {e}");
        assert_eq!(f.read(&f.ns("battery_calibration")), "0\n");

        // Na tomada: começa e o arquivo manda (visível após "reinício").
        f.write("sys/class/power_supply/ACAD/online", "1\n");
        c.start_calibration(&hw).expect("inicia");
        assert_eq!(f.read(&f.ns("battery_calibration")), "1\n");
        let mut d2 = DevState::new(); // "serviço reiniciado"
        tick(&mut d2, &hw, &opts(), Instant::now());
        assert_eq!(d2.snapshot().calibrating, DevNum::known(1));

        // Outra em andamento: recusado. Limite também.
        let e = c.start_calibration(&hw).unwrap_err();
        assert!(e.contains("andamento"), "motivo: {e}");
        c.dev.calibrating = Some(true);
        let e = c.set_battery_limit(&hw, true).unwrap_err();
        assert!(e.contains("calibração"), "motivo: {e}");

        // O ciclo nunca começa uma calibração sozinho.
        let mut d3 = DevState::new();
        for i in 0..3 {
            tick(
                &mut d3,
                &hw,
                &opts(),
                Instant::now() + Duration::from_secs(i),
            );
        }
        assert_eq!(d3.calibrating, Some(true)); // leu o arquivo
        f.write(&f.ns("battery_calibration"), "0\n");
        let mut d4 = DevState::new();
        for i in 0..3 {
            tick(
                &mut d4,
                &hw,
                &opts(),
                Instant::now() + Duration::from_secs(i),
            );
        }
        assert_eq!(f.read(&f.ns("battery_calibration")), "0\n");

        // Parar grava 0 — até na bateria.
        c.dev.calibrating = Some(true);
        f.write(&f.ns("battery_calibration"), "1\n");
        f.write("sys/class/power_supply/ACAD/online", "0\n");
        c.stop_calibration(&hw).expect("parar");
        assert_eq!(f.read(&f.ns("battery_calibration")), "0\n");
    }

    /// Fim 1: o arquivo volta a 0 sozinho → nota de fim sinalizado.
    /// Fim 2 (suposição): descarregou <15%, voltou a 100% por 10 min
    /// → o serviço grava 0.
    #[test]
    fn m4_calibracao_dois_jeitos_de_terminar() {
        let f = FakeDev::new();
        let hw = f.hw();

        // Fim sinalizado pelo driver.
        f.write(&f.ns("battery_calibration"), "1\n");
        let mut d = DevState::new();
        let t0 = Instant::now();
        tick(&mut d, &hw, &opts(), t0);
        assert_eq!(d.calibrating, Some(true));
        f.write(&f.ns("battery_calibration"), "0\n");
        let notes = devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(61),
            false,
        );
        assert!(
            notes.iter().any(|n| n.contains("calibração terminada")),
            "notas: {notes:?}"
        );
        assert_eq!(d.calibrating, Some(false));

        // Fim por carga: <15% → 100% sustentado por 10 min → grava 0.
        f.write(&f.ns("battery_calibration"), "1\n");
        f.write("sys/class/power_supply/BAT1/capacity", "10\n");
        let mut d = DevState::new();
        tick(&mut d, &hw, &opts(), t0);
        assert_eq!(d.calibrating, Some(true));
        // 61 s: releitura do arquivo + conferência de carga (<15%).
        let notes = devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(61),
            false,
        );
        assert!(d.calibrating == Some(true));
        assert!(notes.is_empty() || !notes.iter().any(|n| n.contains("concluída")));
        // Carga a 100%: começa a contagem dos 10 minutos.
        f.write("sys/class/power_supply/BAT1/capacity", "100\n");
        devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(122),
            false,
        );
        assert_eq!(f.read(&f.ns("battery_calibration")), "1\n");
        // Antes dos 10 minutos: ainda não grava (a leitura do arquivo
        // e a da carga dividem a mesma cadência de 60 s).
        devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(122 + 599),
            false,
        );
        assert_eq!(f.read(&f.ns("battery_calibration")), "1\n");
        // Depois: grava 0 e nota a conclusão.
        let notes = devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(122 + 599 + 61),
            false,
        );
        assert_eq!(f.read(&f.ns("battery_calibration")), "0\n");
        assert!(notes.iter().any(|n| n.contains("concluída")), "{notes:?}");
    }

    /// Serviço reiniciado no meio de uma calibração: o limite guardado
    /// não é gravado até ela terminar, e então é conferido relendo.
    #[test]
    fn m4_limite_espera_a_calibracao_terminar() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut o = opts();
        o.battery_limit = Some(true);
        f.write(&f.ns("battery_calibration"), "1\n");
        let mut d = DevState::new();
        let t0 = Instant::now();
        tick(&mut d, &hw, &o, t0);
        assert_eq!(f.read(&f.ns("battery_limiter")), "0\n");
        f.write(&f.ns("battery_calibration"), "0\n");
        tick(&mut d, &hw, &o, t0 + Duration::from_secs(61));
        assert_eq!(f.read(&f.ns("battery_limiter")), "1\n");
    }

    /// "Parar" também é um fim, e o limite é conferido relendo o
    /// hardware: aqui o firmware o desligou durante a calibração.
    #[test]
    fn m4_parar_confere_o_limite_guardado() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut o = opts();
        o.battery_limit = Some(true);
        f.write(&f.ns("battery_limiter"), "1\n");
        let mut c = crate::control::Control::from_state(&nc_core::ServiceState::default(), false);
        let t0 = Instant::now();
        tick(&mut c.dev, &hw, &o, t0);
        c.start_calibration(&hw).expect("inicia");
        tick(&mut c.dev, &hw, &o, t0 + Duration::from_secs(1));
        f.write(&f.ns("battery_limiter"), "0\n");
        c.stop_calibration(&hw).expect("para");
        assert_eq!(c.dev.snapshot().calibrating, DevNum::known(0));
        tick(&mut c.dev, &hw, &o, t0 + Duration::from_secs(2));
        assert_eq!(f.read(&f.ns("battery_limiter")), "1\n");
    }

    /// Releitura de 5 minutos: só limite e USB. O tempo do teclado
    /// gera linha no log do kernel e não entra em ciclo.
    #[test]
    fn m4_releitura_lenta_so_le_limite_e_usb() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut d = DevState::new();
        let t0 = Instant::now();
        tick(&mut d, &hw, &opts(), t0);
        f.write(&f.ns("battery_limiter"), "1\n");
        f.write(&f.ns("usb_charging"), "20\n");
        f.write(&f.ns("backlight_timeout"), "1\n");
        tick(&mut d, &hw, &opts(), t0 + Duration::from_secs(301));
        let s = d.snapshot();
        assert_eq!(s.battery_limit, DevNum::known(1));
        assert_eq!(s.usb_charging, DevNum::known(20));
        assert_eq!(s.keyboard_timeout, DevNum::known(0), "leu o teclado");
    }

    /// Perfis permitidos acompanham a fonte lida na hora (armadilha 4).
    #[test]
    fn m4_permitidos_mudam_com_a_fonte() {
        let f = FakeDev::new();
        let hw = f.hw();
        let mut d = DevState::new();
        let t0 = Instant::now();
        tick(&mut d, &hw, &opts(), t0);
        assert_eq!(d.allowed_profiles.len(), 4);
        f.write("sys/class/power_supply/ACAD/online", "0\n");
        devices_tick(
            &mut d,
            &hw,
            &opts(),
            true,
            t0 + Duration::from_secs(1),
            true,
        );
        assert_eq!(
            d.allowed_profiles,
            vec!["low-power".to_string(), "balanced".to_string()]
        );
        assert_eq!(d.snapshot().power_source, "battery");
    }
}
