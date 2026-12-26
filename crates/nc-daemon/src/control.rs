//! Ciclo de controle: junta a leitura dos sensores, o `FanController`
//! puro do nc-core e a escrita conferida do nc-hw. É aqui que o preset
//! aplicado vira `fan_speed` — e onde a parada segura grava `0,0`.

use std::time::Instant;

use nc_core::fans::{self, Decision, FanController, FanPair, PRESET_CUSTOM, PresetInfo, Sample};
use nc_core::{ServiceState, Telemetry, VALID_GPU_FAN, VALID_GPU_TEMP};
use nc_hw::SysfsHw;
use nc_hw::write::{DevWrite, WriteCheck};

use crate::devices::DevState;

/// Motivo legível quando o controle está bloqueado pelo DAMX.
/// Texto do DESIGN.md — é o que a janela mostra ao recusar o pedido.
/// Vive no nc-core porque a janela também mostra a mesma frase.
pub use nc_core::DAMX_BLOCK_MSG;

/// Agenda de repetição depois de uma escrita não confirmada (regra 9).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fail {
    None,
    /// Pedido não confirmado: regravar a cada 5 s — ou a cada ciclo
    /// enquanto a proteção estiver ativa.
    Retry(Instant),
    /// Nem o `0,0` confirmou: regravar a cada ciclo.
    EveryCycle,
}

/// O controle ativo: preset aplicado, máquina de estados e se o serviço
/// pode escrever (regra 8: nunca com o DAMX ativo).
pub struct Control {
    pub fc: FanController,
    /// Nome exibido em `Status.preset` (id de preset ou "personalizado").
    pub preset_name: String,
    /// `false` enquanto o DAMX estiver ativo ou não der para saber:
    /// telemetria segue, mas nenhuma escrita sai.
    pub can_write: bool,
    /// Não deu para saber se o DAMX está ativo. O serviço não controla,
    /// mas devolve o `0,0`: parar de controlar com um valor manual
    /// gravado deixaria a ventoinha presa nele, sem proteção.
    pub damx_unknown: bool,
    /// `true` entre o aviso de suspensão e a volta (regra 6): sem ele o
    /// ciclo veria `fan_speed != alvo` e regravaria o preset antes de a
    /// máquina dormir.
    pub suspended: bool,
    /// Ciclos com leituras válidas que faltam para voltar a gravar
    /// depois da suspensão.
    resume_hold: u8,
    /// Último valor gravado e confirmado — serve para notar quando
    /// `fan_speed` é mudado por fora.
    written: Option<(u8, u8)>,
    /// Último valor lido no `fan_speed` pelo ciclo (sempre fresco, sem
    /// cache) — é o que a telemetria publica.
    pub last_seen: Option<(u8, u8)>,
    /// Escrita não confirmada pendente de repetição.
    fail: Fail,
    /// Regra 7: mudou tomada, bateria ou perfil → regravar mesmo que
    /// `fan_speed` já mostre o alvo.
    force_write: bool,
    /// Estado da última decisão, para `GetStatus`.
    pub protection: bool,
    pub cooling_failed: bool,
    /// Bateria, teclado e perfil (M4) — mesmo lock que as ventoinhas,
    /// para uma troca de perfil nunca cruzar com uma gravação.
    pub dev: DevState,
}

/// Presets que o serviço conhece: fábrica + salvos pelo usuário.
pub fn all_presets(st: &ServiceState) -> Vec<PresetInfo> {
    let mut v = fans::builtin_presets();
    v.extend(st.custom_presets.iter().cloned());
    v
}

/// Resolve a configuração aplicada a partir do estado salvo. Primeira
/// vez (ou preset que sumiu): Automático.
pub fn initial_config(st: &ServiceState) -> (FanPair, String) {
    let auto = fans::builtin_presets().remove(0);
    match st.active_preset.as_deref() {
        Some(PRESET_CUSTOM) => {
            let pair = st.fan_pair.clone().unwrap_or(auto.pair);
            (pair, PRESET_CUSTOM.to_string())
        }
        Some(id) => match all_presets(st).into_iter().find(|p| p.id == id) {
            Some(p) => {
                let name = p.name;
                (p.pair, name)
            }
            None => (auto.pair, auto.name),
        },
        None => (auto.pair, auto.name),
    }
}

impl Control {
    pub fn from_state(st: &ServiceState, damx_active: bool) -> Self {
        let (pair, name) = initial_config(st);
        Self {
            fc: FanController::new(pair),
            preset_name: name,
            can_write: !damx_active,
            damx_unknown: false,
            suspended: false,
            resume_hold: 0,
            written: None,
            last_seen: None,
            fail: Fail::None,
            force_write: false,
            protection: false,
            cooling_failed: false,
            dev: DevState::new(),
        }
    }

    /// Aplica um preset ou ajuste personalizado. O nome novo só é
    /// assumido depois que a configuração passou pela validação.
    pub fn apply(&mut self, pair: FanPair, name: String) {
        self.fc.set_config(pair);
        self.preset_name = name;
    }

    /// Bloqueio pelo DAMX: o motivo que `SetPreset`/`SetFanConfig`
    /// devolvem (texto do DESIGN.md).
    pub fn write_block_reason(&self) -> Option<&'static str> {
        if self.can_write {
            None
        } else if self.damx_unknown {
            Some("Não foi possível saber se o DAMX está ativo. Tente de novo em alguns segundos.")
        } else {
            Some(DAMX_BLOCK_MSG)
        }
    }

    /// Aviso de suspensão: marca ANTES de gravar o `0,0` e soltar o
    /// inibidor — a partir daqui nenhum ciclo grava.
    pub fn suspend(&mut self) {
        self.suspended = true;
    }

    /// Retorno de suspensão: apaga a mediana e espera duas leituras
    /// válidas antes de voltar a gravar. Os dispositivos M4 relêem
    /// tudo e reaplicam as escolhas guardadas (regras 4 e 5).
    pub fn resume(&mut self) {
        self.suspended = false;
        self.fc.clear_smoothing();
        self.resume_hold = 2;
        self.dev.refresh_due();
    }

    // --- M4: bateria, teclado e perfil ---
    // Pedido durante a suspensão é recusado. Falhou: o motivo que
    // volta é a frase da tela, e o detalhe vai para o journal (armadilha
    // 11 — a recusa do driver pode ser silenciosa). Após cada gravação os
    // arquivos são relidos (regra 4).

    /// Calibração em andamento: quem manda é o arquivo, lido na hora
    /// — o cache só cobre uma leitura impossível.
    fn calibrando(&self, hw: &SysfsHw) -> bool {
        hw.battery_calibration()
            .unwrap_or_else(|_| self.dev.calibrating == Some(true))
    }

    /// Liga/desliga o limite de 80%. Recusado durante a calibração.
    pub fn set_battery_limit(&mut self, hw: &SysfsHw, on: bool) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        if self.calibrando(hw) {
            return Err("Pare a calibração antes de mudar o limite.".into());
        }
        self.dev_write(hw, |h| h.set_battery_limit(on))?;
        self.dev.battery_limit = Some(on);
        Ok(())
    }

    /// Nível de carga USB desligado (0, 10, 20, 30 — já validado).
    pub fn set_usb_charging(&mut self, hw: &SysfsHw, level: i64) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        self.dev_write(hw, |h| h.set_usb_charging(level))?;
        self.dev.usb_charging = Some(level);
        Ok(())
    }

    /// Apagar o teclado após ~30 s.
    pub fn set_keyboard_timeout(&mut self, hw: &SysfsHw, on: bool) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        self.dev_write(hw, |h| h.set_backlight_timeout(on))?;
        self.dev.keyboard_timeout = Some(on);
        Ok(())
    }

    /// Perfil de energia (nome já validado contra a lista permitida).
    /// O driver zera o `fan_speed` ao mudar o perfil: com sucesso OU
    /// não, a próxima gravação de ventoinha é forçada (item 9).
    pub fn set_power_profile(&mut self, hw: &SysfsHw, name: &str) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        let r = self.dev_write(hw, |h| h.set_platform_profile(name));
        self.force_reapply();
        r?;
        self.dev.profile = Some(name.to_string());
        Ok(())
    }

    /// Começa a calibração: só na tomada, com bateria presente e
    /// nenhuma outra em andamento.
    pub fn start_calibration(&mut self, hw: &SysfsHw) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        if self.calibrando(hw) {
            return Err("Já existe uma calibração em andamento.".into());
        }
        if hw.ac_online().ok() != Some(true) {
            return Err("A calibração só começa com o notebook na tomada.".into());
        }
        if hw.battery_status().is_err() {
            return Err("Não foi possível ler a bateria.".into());
        }
        self.dev_write(hw, |h| h.set_battery_calibration(true))?;
        self.dev.calibrating = Some(true);
        Ok(())
    }

    /// Para a calibração — gravar 0 sempre pode.
    pub fn stop_calibration(&mut self, hw: &SysfsHw) -> Result<(), String> {
        if self.suspended {
            return Err("O notebook está suspendendo. Tente de novo.".into());
        }
        self.dev_write(hw, |h| h.set_battery_calibration(false))?;
        self.dev.calibrating = Some(false);
        Ok(())
    }

    /// Escrita M4 comum: tenta, manda reler os arquivos no próximo
    /// ciclo (regra 4). Quem chama atualiza o valor publicado quando
    /// confirma, para a janela não ver o antigo por um ciclo. Na falha,
    /// o detalhe técnico vai para o journal e a tela recebe a frase curta.
    fn dev_write(
        &mut self,
        hw: &SysfsHw,
        f: impl FnOnce(&SysfsHw) -> DevWrite,
    ) -> Result<(), String> {
        let r = f(hw);
        self.dev.refresh_reads();
        match r {
            DevWrite::Confirmed => Ok(()),
            DevWrite::Failed(m) => {
                eprintln!("nitro-controld: {m}");
                Err("O notebook não aceitou a mudança. A tela mostra o valor real.".into())
            }
        }
    }

    /// Regra 7: regravar o alvo no próximo ciclo mesmo que `fan_speed`
    /// já mostre o valor certo (ele só mostra o último pedido).
    pub fn force_reapply(&mut self) {
        self.force_write = true;
    }

    /// Monta a amostra do ciclo a partir da telemetria lida — a CPU já
    /// chega combinada (`cpu_temp_for_control` no main: a maior entre
    /// acer e coretemp, cada uma com checagem de faixa).
    pub fn sample(tele: &Telemetry, gpu_suspended: bool) -> Sample {
        Sample {
            at: Instant::now(),
            cpu_temp_mc: (tele.valid_mask & nc_core::VALID_CPU_TEMP != 0)
                .then_some(tele.cpu_temp_mc),
            gpu_temp_mc: (tele.valid_mask & VALID_GPU_TEMP != 0).then_some(tele.gpu_temp_mc),
            gpu_suspended,
            cpu_fan_rpm: (tele.valid_mask & nc_core::VALID_CPU_FAN != 0)
                .then_some(tele.cpu_fan_rpm),
            gpu_fan_rpm: (tele.valid_mask & VALID_GPU_FAN != 0).then_some(tele.gpu_fan_rpm),
        }
    }

    /// Um ciclo: decide e, se preciso, grava. Devolve a decisão já com
    /// a falha de escrita incorporada (`cooling_failed`).
    pub fn tick(&mut self, hw: &SysfsHw, sample: &Sample) -> Decision {
        let mut d = self.fc.tick(sample);
        // Leitura fresca (sem cache) todo ciclo: serve para "alguém
        // mudou", para a banda morta — e é o valor que a telemetria
        // publica, sem os 5 s de defasagem do cache.
        self.last_seen = hw.fan_speed_pct().ok();
        let current = self.last_seen.unwrap_or((u8::MAX, u8::MAX));

        if self.suspended {
            // Regra 6: entre o aviso e a volta, o ciclo não grava.
            self.protection = false;
            self.cooling_failed = false;
            return d;
        }
        if !self.can_write && self.damx_unknown {
            d.notes
                .push("situação do DAMX desconhecida: ventoinhas em automático".into());
            d.cooling_failed = false;
            if current != (0, 0) {
                match hw.restore_auto() {
                    WriteCheck::Confirmed => self.written = Some((0, 0)),
                    WriteCheck::Failed(m) | WriteCheck::Unrecoverable(m) => {
                        d.cooling_failed = true;
                        d.notes.push(m);
                    }
                }
            }
            self.protection = false;
            self.cooling_failed = d.cooling_failed;
            return d;
        }
        if !self.can_write {
            // DAMX no comando: nada de escrita — e proteção não é
            // marcada, porque o firmware/DAMX é quem decide.
            d.notes
                .push("DAMX ativo: controle de ventoinhas desligado".into());
            self.protection = false;
            self.cooling_failed = d.cooling_failed;
            return d;
        }
        if self.resume_hold > 0 {
            // Volta de suspensão: espera leituras válidas antes de
            // regravar qualquer coisa.
            if sample.cpu_temp_mc.is_some()
                && (sample.gpu_temp_mc.is_some() || sample.gpu_suspended)
            {
                self.resume_hold -= 1;
            }
            self.protection = false;
            self.cooling_failed = false;
            return d;
        }

        // Falha anterior: regravar quando vencer a agenda (5 s, ou já
        // na proteção; 0,0 não confirmado repete todo ciclo).
        let retry_due = self.retry_due(sample.at, d.protection);
        // Pedido recusado há menos de 5 s: o `0,0` já está gravado, espera
        // a agenda em vez de tentar a cada ciclo.
        let waiting = self.fail != Fail::None && !retry_due;
        if let Some(target) = d.target
            && !waiting
            && (retry_due || self.force_write || fans::should_write(self.written, current, target))
        {
            self.force_write = false;
            match hw.set_fan_speed(target.0, target.1) {
                WriteCheck::Confirmed => {
                    self.written = Some(target);
                    self.fail = Fail::None;
                    self.fc.clear_write_failure();
                }
                WriteCheck::Failed(m) => {
                    self.fail = Fail::Retry(sample.at + std::time::Duration::from_secs(5));
                    self.fc.note_write_failure();
                    d.cooling_failed = true;
                    d.notes.push(m);
                }
                WriteCheck::Unrecoverable(m) => {
                    self.fail = Fail::EveryCycle;
                    self.fc.note_write_failure();
                    d.cooling_failed = true;
                    d.notes.push(m);
                }
            }
        }
        self.protection = d.protection;
        self.cooling_failed = d.cooling_failed;
        d
    }

    /// A agenda de repetição de uma falha de escrita (item 11):
    /// pedido que falhou → nova tentativa a cada 5 s, ou já no próximo
    /// ciclo quando a proteção está ativa; `0,0` não confirmado → todo
    /// ciclo. Sem falha, `false`.
    fn retry_due(&self, now: Instant, protection: bool) -> bool {
        match self.fail {
            Fail::None => false,
            Fail::Retry(at) => now >= at || protection,
            Fail::EveryCycle => true,
        }
    }

    /// Parada segura (regra 5): sempre grava `0,0`, mesmo com o
    /// controle desligado — o driver é o mesmo para os dois daemons.
    pub fn safe_stop(hw: &SysfsHw) -> WriteCheck {
        hw.restore_auto()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_inicial_e_automatico() {
        let st = ServiceState::default();
        let (pair, name) = initial_config(&st);
        assert!(pair.both_auto());
        assert_eq!(name, "Automático");
    }

    #[test]
    fn config_inicial_le_preset_salvo() {
        let st = ServiceState {
            active_preset: Some("jogo".into()),
            ..Default::default()
        };
        let (pair, name) = initial_config(&st);
        assert_eq!(name, "Jogo");
        assert_eq!(pair.cpu.curve, vec![40, 50, 64, 80, 95, 100]);
    }

    #[test]
    fn config_inicial_personalizado() {
        let st = ServiceState {
            active_preset: Some(PRESET_CUSTOM.into()),
            fan_pair: Some(FanPair {
                cpu: nc_core::fans::FanSpec::fixed(35),
                gpu: nc_core::fans::FanSpec::auto(),
            }),
            ..Default::default()
        };
        let (pair, name) = initial_config(&st);
        assert_eq!(name, PRESET_CUSTOM);
        assert_eq!(pair.cpu.fixed_pct, 35);
    }

    #[test]
    fn preset_sumido_cai_no_automatico() {
        let st = ServiceState {
            active_preset: Some("nao-existe".into()),
            ..Default::default()
        };
        let (_pair, name) = initial_config(&st);
        assert_eq!(name, "Automático");
    }

    // --- Itens 11, 12 e 13: ciclo de controle contra hardware falso ---

    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// Raiz falsa mínima: nitro_sense com version + fan_speed.
    struct FakeHw {
        dir: std::path::PathBuf,
    }

    impl FakeHw {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-ctl-{}-{}",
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
            Self { dir }
        }

        fn hw(&self) -> SysfsHw {
            SysfsHw::new(std::fs::canonicalize(&self.dir).expect("canon"))
        }

        fn fan_speed(&self) -> String {
            fs::read_to_string(self.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed"))
                .expect("fan_speed")
        }
    }

    impl Drop for FakeHw {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Amostra de CPU/GPU a `t` °C e ventoinhas a `rpm`.
    fn sample(cpu_mc: i64, gpu_mc: i64, rpm: i64) -> Sample {
        Sample {
            at: Instant::now(),
            cpu_temp_mc: Some(cpu_mc),
            gpu_temp_mc: Some(gpu_mc),
            gpu_suspended: false,
            cpu_fan_rpm: Some(rpm),
            gpu_fan_rpm: Some(rpm),
        }
    }

    /// Item 11: falha de escrita NÃO é limpa por should_write=false.
    /// Com `0,0` irrecuperável a repetição é a cada ciclo — e só uma
    /// gravação confirmada tira o alerta.
    #[test]
    fn item11_falha_repete_e_so_limpa_com_gravacao() {
        let f = FakeHw::new();
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.apply(
            FanPair {
                cpu: nc_core::fans::FanSpec::fixed(50),
                gpu: nc_core::fans::FanSpec::fixed(50),
            },
            "personalizado".into(),
        );
        // fan_speed só de leitura: nem o pedido nem o 0,0 gravam.
        let fan = f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed");
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&fan, perm).expect("p");
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(d.cooling_failed);
        // No Automático o alvo já é 0,0 (should_write=false): a falha
        // ainda assim é regravada — e como não confirma, o alerta fica.
        let auto = fans::builtin_presets().remove(0);
        c.apply(auto.pair, auto.name);
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(d.cooling_failed);
        // Volta a permissão: o ciclo seguinte grava; a decisão seguinte
        // já sai sem o alerta (ele só limpa com gravação confirmada).
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&fan, perm).expect("p");
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "0,0\n");
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(!d.cooling_failed);
    }

    /// Depois de um pedido recusado, o ciclo espera os 5 s da agenda
    /// mesmo com `fan_speed` (0,0) diferente do alvo — só a proteção
    /// não espera.
    #[test]
    fn revisao2_ciclo_respeita_a_agenda() {
        let f = FakeHw::new();
        let hw = f.hw();
        let st = ServiceState {
            active_preset: Some("jogo".into()),
            ..Default::default()
        };
        let mut c = Control::from_state(&st, false);
        let agora = Instant::now();
        c.fail = Fail::Retry(agora + Duration::from_secs(60));
        c.tick(&hw, &sample(55_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "0,0\n");
        c.fail = Fail::Retry(agora);
        c.tick(&hw, &sample(55_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "57,55\n");
        assert_eq!(c.fail, Fail::None);
    }

    /// Consulta ao DAMX falhou com um valor manual gravado: devolve o
    /// `0,0`. Com o DAMX ativo de verdade, não toca.
    #[test]
    fn revisao2_damx_desconhecido_devolve_automatico() {
        let f = FakeHw::new();
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.apply(
            FanPair {
                cpu: nc_core::fans::FanSpec::fixed(30),
                gpu: nc_core::fans::FanSpec::fixed(30),
            },
            "personalizado".into(),
        );
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "30,30\n");
        c.can_write = false;
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "30,30\n");
        c.damx_unknown = true;
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "0,0\n");
    }

    /// Item 11, agenda: pedido não confirmado repete em 5 s — ou já no
    /// ciclo seguinte sob proteção; `0,0` não confirmado repete sempre.
    #[test]
    fn item11_agenda_de_repeticao() {
        let mut c = Control::from_state(&ServiceState::default(), false);
        let t0 = Instant::now();
        assert!(!c.retry_due(t0, false));
        c.fail = Fail::Retry(t0 + Duration::from_secs(5));
        assert!(!c.retry_due(t0 + Duration::from_secs(1), false));
        assert!(c.retry_due(t0 + Duration::from_secs(5), false));
        // Na proteção não espera os 5 s.
        assert!(c.retry_due(t0 + Duration::from_secs(1), true));
        c.fail = Fail::EveryCycle;
        assert!(c.retry_due(t0, false));
    }

    /// Item 12 (regra 7): `force_reapply` grava mesmo com `fan_speed`
    /// já mostrando o alvo — o registro só diz o último pedido.
    /// Prova: com o arquivo só de leitura, a tentativa vira falha; sem
    /// o `force`, nenhuma escrita sairia.
    #[test]
    fn item12_mudanca_de_fonte_regrava_mesmo_igual() {
        let f = FakeHw::new();
        let hw = f.hw();
        fs::write(
            f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed"),
            "50,50\n",
        )
        .expect("fan_speed");
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.apply(
            FanPair {
                cpu: nc_core::fans::FanSpec::fixed(50),
                gpu: nc_core::fans::FanSpec::fixed(50),
            },
            "personalizado".into(),
        );
        c.written = Some((50, 50));
        let fan = f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed");
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&fan, perm).expect("p");
        // Sem force: alvo == arquivo == último gravado → não tenta.
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(!d.cooling_failed);
        // Com force (mudança de fonte/perfil): a tentativa acontece e
        // a falha aparece — a escrita saiu do ciclo.
        c.force_reapply();
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(d.cooling_failed);
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&fan, perm).expect("p");
    }

    /// Item 13 (regra 8): com o DAMX ativo nenhum ciclo grava, nem sob
    /// calor extremo, e a proteção não é marcada — o motivo vai para o
    /// pedido de escrita com o texto do DESIGN.md.
    #[test]
    fn item13_damx_ativo_nao_grava_nada() {
        let f = FakeHw::new();
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), true);
        assert_eq!(c.write_block_reason(), Some(DAMX_BLOCK_MSG));
        // CPU a 99 °C com ventoinha parada: mesmo assim, zero escrita.
        let d = c.tick(&hw, &sample(99_000, 99_000, 0));
        assert_eq!(f.fan_speed(), "0,0\n");
        assert!(!c.protection);
        assert!(d.notes.iter().any(|n| n.contains("DAMX")));
        // A parada segura com DAMX é responsabilidade do main
        // (confere o vigia antes de qualquer 0,0).
    }

    // --- M4, item 9: troca de perfil reaplica o preset das ventoinhas ---

    /// Fake com o platform_profile que imita o driver real: ao receber
    /// `quiet`/`low-power` o driver zera o fan_speed ANTES de trocar —
    /// e zera mesmo quando a troca falha no meio (armadilha 8).
    fn dev_fake(f: &FakeHw) {
        let acpi = f.dir.join("sys/firmware/acpi");
        fs::create_dir_all(&acpi).expect("acpi");
        fs::write(acpi.join("platform_profile"), "balanced\n").expect("prof");
        fs::write(
            acpi.join("platform_profile_choices"),
            "low-power quiet balanced balanced-performance\n",
        )
        .expect("choices");
    }

    /// Após `set_power_profile`, o próximo ciclo grava o alvo mesmo que
    /// `fan_speed` já o mostre — e mesmo quando a troca falhou.
    #[test]
    fn m4_pedido_de_perfil_forca_regravacao_no_ciclo() {
        let f = FakeHw::new();
        dev_fake(&f);
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.apply(
            FanPair {
                cpu: nc_core::fans::FanSpec::fixed(50),
                gpu: nc_core::fans::FanSpec::fixed(50),
            },
            "personalizado".into(),
        );
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "50,50\n");

        // O driver zerou no meio da troca (armadilha 8) — o ciclo
        // seguinte reaplica sem esperar os 5 s da detecção.
        fs::write(
            f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed"),
            "0,0\n",
        )
        .expect("driver zerou");
        c.set_power_profile(&hw, "quiet").expect("perfil");
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "50,50\n", "preset não voltou");

        // Troca recusada pelo driver (arquivo 0444): mesmo assim o
        // próximo ciclo regrava — prova: arquivo só de leitura, a
        // tentativa aparece como falha de resfriamento.
        let prof = f.dir.join("sys/firmware/acpi/platform_profile");
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&prof).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&prof, perm).expect("p");
        assert!(c.set_power_profile(&hw, "balanced").is_err());
        let mut perm = fs::metadata(&prof).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&prof, perm).expect("p");
        let fan = f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed");
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&fan, perm).expect("p");
        // Sem o force, alvo == arquivo == último gravado → não tenta.
        let d = c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert!(d.cooling_failed, "falhou sem tentar regravar");
        let mut perm = fs::metadata(&fan).expect("m").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&fan, perm).expect("p");
    }

    /// Com a proteção ativa, o que volta após o pedido de perfil é
    /// `100,100`.
    #[test]
    fn m4_perfil_com_protecao_volta_100_100() {
        let f = FakeHw::new();
        dev_fake(&f);
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.apply(
            FanPair {
                cpu: nc_core::fans::FanSpec::fixed(40),
                gpu: nc_core::fans::FanSpec::fixed(40),
            },
            "personalizado".into(),
        );
        c.tick(&hw, &sample(50_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "40,40\n");
        // O driver zerou na troca e a CPU já está acima do limite.
        fs::write(
            f.dir.join(nc_hw::NITRO_SENSE_REL).join("fan_speed"),
            "0,0\n",
        )
        .expect("driver zerou");
        c.set_power_profile(&hw, "low-power").expect("perfil");
        c.tick(&hw, &sample(96_000, 50_000, 3_000));
        // A proteção manual exige duas leituras quentes seguidas.
        c.tick(&hw, &sample(96_000, 50_000, 3_000));
        assert_eq!(f.fan_speed(), "100,100\n");
        assert!(c.protection);
    }

    /// Pedidos de dispositivo durante a suspensão são recusados.
    #[test]
    fn m4_pedidos_recusados_na_suspensao() {
        let f = FakeHw::new();
        dev_fake(&f);
        let hw = f.hw();
        let mut c = Control::from_state(&ServiceState::default(), false);
        c.suspend();
        for r in [
            c.set_battery_limit(&hw, true).map(|_| ()),
            c.set_usb_charging(&hw, 10).map(|_| ()),
            c.set_keyboard_timeout(&hw, true).map(|_| ()),
            c.set_power_profile(&hw, "quiet").map(|_| ()),
            c.start_calibration(&hw).map(|_| ()),
            c.stop_calibration(&hw).map(|_| ()),
        ] {
            let e = r.unwrap_err();
            assert!(e.contains("suspendendo"), "motivo: {e}");
        }
    }
}
