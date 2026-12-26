#![forbid(unsafe_code)]

//! Tipos, validações e estado do Nitro Control.
//! Sem acesso a arquivos, D-Bus ou hardware: só dados e regras.

use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

pub mod fans;

/// Nome do serviço no D-Bus. Único lugar onde ele aparece: pode mudar com o app.
pub const BUS_NAME: &str = "org.nitrocontrol.Daemon1";
/// Caminho do objeto no D-Bus.
pub const OBJECT_PATH: &str = "/org/nitrocontrol/Daemon1";
/// Código da tecla Nitro medido na M0 (KEY_PRESENTATION).
pub const NITRO_KEY_CODE: u32 = 425;
/// Nome do teclado interno que emite a tecla Nitro (medido na M0). O
/// dispositivo é procurado pelo nome — o número do `eventN` muda.
pub const NITRO_KEY_DEVICE: &str = "AT Translated Set 2 keyboard";
/// Nome da bandeja no D-Bus da sessão: uma só por sessão; a segunda
/// instância sai sem erro.
pub const AGENT_BUS_NAME: &str = "org.nitrocontrol.Agent1";
/// Nome da janela no D-Bus da sessão: uma só por sessão, com `Close`
/// e `Show`.
pub const WINDOW_BUS_NAME: &str = "org.nitrocontrol.Window1";
/// Caminho do objeto da janela (interface `org.nitrocontrol.Window1`).
pub const WINDOW_PATH: &str = "/org/nitrocontrol/Window1";
/// Arquivo de autostart da bandeja (instalado em
/// `/etc/xdg/autostart/`; a cópia de desligar vai para
/// `~/.config/autostart/`).
pub const AGENT_AUTOSTART_FILE: &str = "nitro-control-agent.desktop";
/// Linha que marca a cópia de autostart como nossa — só um arquivo
/// com ela pode ser apagado pelo "ligar" da opção (regra: nunca
/// apagar um arquivo que não é nosso).
pub const AUTOSTART_MARK: &str = "X-NitroControl-Agent=true";

/// A cópia de autostart em `~/.config` é nossa? Só apaga a nossa.
pub fn autostart_eh_nossa(content: &str) -> bool {
    content.lines().any(|l| l.trim() == AUTOSTART_MARK)
}

/// Pode gravar por cima do que há em `~/.config/autostart`? Só se não
/// existe nada ou se o arquivo é nosso. Existe e não deu para ler:
/// não é nosso até prova em contrário.
pub fn autostart_pode_gravar(lido: &std::io::Result<String>) -> bool {
    match lido {
        Ok(c) => autostart_eh_nossa(c),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Cópia de desligar: o conteúdo do `.desktop` instalado com
/// `Hidden=true` (e a nossa marca, se a fonte ainda não tiver).
/// `Hidden` anterior é substituído, não duplicado.
pub fn autostart_hidden_copy(original: &str) -> String {
    let mut out: String = original
        .lines()
        .filter(|l| !l.trim_start().starts_with("Hidden="))
        .collect::<Vec<_>>()
        .join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !autostart_eh_nossa(original) {
        out.push_str(AUTOSTART_MARK);
        out.push('\n');
    }
    out.push_str("Hidden=true\n");
    out
}

/// Motivo mostrado quando o controle está bloqueado pelo DAMX —
/// texto do DESIGN.md, usado pelo serviço na recusa e pela janela
/// no aviso.
pub const DAMX_BLOCK_MSG: &str =
    "O DAMX está controlando as ventoinhas. Desligue-o para usar os presets.";
/// Intervalo do ciclo de leitura do serviço.
pub const POLL_INTERVAL_MS: u64 = 1_000;

/// Temperatura considerada inválida pela regra de proteção:
/// leitura fora de 1 a 115 °C (em milésimos de grau).
pub const TEMP_MIN_MC: i64 = 1_000;
pub const TEMP_MAX_MC: i64 = 115_000;

/// Porcentagem de ventoinha permitida: 0 (automático) ou 20 a 100.
/// O driver aceita 1 a 19, nós não (risco térmico).
pub const DUTY_MIN_PCT: u8 = 20;
pub const DUTY_MAX_PCT: u8 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorError {
    /// Falha de leitura (arquivo ausente, permissão, I/O).
    ReadError,
    /// Valor lido fora da faixa física aceita.
    OutOfRange,
}

/// Confere se uma temperatura em milésimos de grau é plausível.
pub fn check_temp_mc(temp_mc: i64) -> Result<i64, SensorError> {
    if (TEMP_MIN_MC..=TEMP_MAX_MC).contains(&temp_mc) {
        Ok(temp_mc)
    } else {
        Err(SensorError::OutOfRange)
    }
}

/// Confere se uma rotação é plausível. Não existe faixa documentada:
/// só negativo é impossível.
pub fn check_fan_rpm(fan_rpm: i64) -> Result<i64, SensorError> {
    if fan_rpm >= 0 {
        Ok(fan_rpm)
    } else {
        Err(SensorError::OutOfRange)
    }
}

/// Valida um pedido de porcentagem de ventoinha: 0 ou 20 a 100.
pub fn validate_duty_pct(duty_pct: i64) -> Result<u8, String> {
    match duty_pct {
        0 => Ok(0),
        d if (DUTY_MIN_PCT as i64..=DUTY_MAX_PCT as i64).contains(&d) => Ok(d as u8),
        d => Err(format!(
            "porcentagem {d} fora do permitido: 0 ou {DUTY_MIN_PCT} a {DUTY_MAX_PCT}"
        )),
    }
}

/// Como classificar a leitura de um sensor que falhou ou veio fora de faixa,
/// conhecendo o estado de energia da GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuReading {
    /// Leitura válida.
    Value(i64),
    /// GPU suspensa: ausência de leitura é sono, não defeito.
    Suspended,
    /// Leitura inválida de verdade (erro ou absurda com a GPU acordada).
    Invalid(&'static str),
}

/// Regra de sanidade para o sensor de temperatura da GPU.
/// GPU sem leitura e `runtime_status` "suspended" está dormindo.
pub fn classify_gpu_temp(
    read: Result<i64, SensorError>,
    runtime_status: Option<&str>,
) -> GpuReading {
    match read {
        Ok(temp_mc) => match check_temp_mc(temp_mc) {
            Ok(t) => GpuReading::Value(t),
            Err(_) => GpuReading::Invalid("temperatura fora da faixa"),
        },
        Err(_) if runtime_status == Some("suspended") => GpuReading::Suspended,
        Err(e) => GpuReading::Invalid(match e {
            SensorError::ReadError => "falha de leitura",
            SensorError::OutOfRange => "temperatura fora da faixa",
        }),
    }
}

// ---------- M4: bateria, teclado e perfil ----------

/// Valor de dispositivo que pode não ser conhecido, com o motivo.
/// `value`: 0/1 para liga-desliga; nível (0,10,20,30) para USB.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DevNum {
    pub known: bool,
    pub value: i64,
    /// Motivo quando `known == false` ("Não foi possível ler", ...).
    pub reason: String,
}

impl DevNum {
    pub fn known(v: i64) -> Self {
        Self {
            known: true,
            value: v,
            reason: String::new(),
        }
    }
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            known: false,
            value: 0,
            reason: reason.into(),
        }
    }
}

/// Resposta de `GetDevices` (M4): estado dos arquivos de controle
/// que não são ventoinha. Lido e mantido pelo serviço — a janela
/// nunca lê `$NS` (cada leitura gera linha no log do kernel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct Devices {
    /// Limite de 80% de carga.
    pub battery_limit: DevNum,
    /// Nível de carga USB desligado: 0, 10, 20 ou 30.
    pub usb_charging: DevNum,
    /// Apagar o teclado após ~30 s.
    pub keyboard_timeout: DevNum,
    /// Calibração em andamento (o que o arquivo diz, não memória).
    pub calibrating: DevNum,
    /// Perfil de energia atual (`""` = desconhecido, ver `profile_reason`).
    pub profile: String,
    /// Motivo quando `profile` é desconhecido.
    pub profile_reason: String,
    /// Perfis permitidos AGORA: cruzamento da lista do driver com a
    /// fonte de energia lida na hora.
    pub allowed_profiles: Vec<String>,
    /// Fonte de energia do instante da leitura: "ac", "battery", "unknown".
    pub power_source: String,
}

/// Perfis aceitos pelo firmware na bateria (armadilha 4): `quiet` e
/// `balanced-performance` são recusados sem tomada.
pub const PROFILE_BATTERY_OK: &[&str] = &["low-power", "balanced"];

/// Perfis permitidos agora: a lista do driver cruzada com a fonte.
/// `on_ac`: `Some(true)` tomada, `Some(false)` bateria, `None` não deu
/// para saber — e sem saber a fonte também só valem os dois da bateria.
pub fn allowed_profiles(choices: &[String], on_ac: Option<bool>) -> Vec<String> {
    choices
        .iter()
        .filter(|p| {
            if on_ac == Some(true) {
                true
            } else {
                PROFILE_BATTERY_OK.contains(&p.as_str())
            }
        })
        .cloned()
        .collect()
}

/// Valida nível de carga USB: só 0, 10, 20 ou 30.
pub fn validate_usb_charging(level: i64) -> Result<i64, String> {
    match level {
        0 | 10 | 20 | 30 => Ok(level),
        v => Err(format!("carga USB {v} fora do permitido: 0, 10, 20 ou 30")),
    }
}

/// Valida pedido de perfil: tem que estar na lista permitida AGORA.
/// `allowed` já vem cruzado com a fonte de energia.
pub fn validate_profile(name: &str, allowed: &[String]) -> Result<(), String> {
    if allowed.iter().any(|p| p == name) {
        Ok(())
    } else if name.trim().is_empty() {
        Err("perfil vazio".into())
    } else {
        Err(format!(
            "perfil {name:?} não é permitido agora (permitidos: {})",
            allowed.join(" ")
        ))
    }
}

/// Resposta de `GetStatus`: o que existe e como está, sem valores em ciclo.
/// Formato no barramento: campos na ordem declarada. Mudar aqui muda a
/// interface — serviço e janela têm que casar.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct Status {
    pub app_version: String,
    pub driver_present: bool,
    pub driver_version: String,
    pub driver_note: String,
    pub sensors: Vec<String>,
    pub features: Vec<String>,
    pub preset: String,
    pub protection_active: bool,
    pub power_source: String,
    pub power_profile: String,
    pub profile_choices: Vec<String>,
    pub nitro_key_code: u32,
    pub nvidia_runtime: String,
}

/// Situação do controle, para a janela escolher o que mostrar.
/// Na M3 o formato do `Telemetry` mudou — serviço e janela sobem juntos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum ControlState {
    /// Ciclo normal.
    Normal,
    /// Proteção ativa: "Resfriamento máximo", sem alarme.
    Protection,
    /// Resfriamento falhou (regra 3): faixa vermelha.
    CoolingFailed,
    /// Sensor inválido na leitura do ciclo (regra 4).
    SensorInvalid,
    /// DAMX no comando: o serviço não grava nada.
    DamxActive,
}

/// Sinal `Telemetry`, 1 vez por segundo.
/// `valid_mask`: bit 0 cpu_temp, 1 gpu_temp, 2 cpu_fan, 3 gpu_fan.
/// `req_*_pct` é o último pedido lido em `fan_speed` (registro, não medida),
/// lido fresco pelo ciclo de controle — sem cache.
/// `curve_*_mc` é a temperatura que a curva usou em cada ventoinha
/// (pode ser maior que a leitura crua: mediana + histerese).
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct Telemetry {
    pub cpu_temp_mc: i64,
    pub gpu_temp_mc: i64,
    pub cpu_fan_rpm: i64,
    pub gpu_fan_rpm: i64,
    pub req_cpu_pct: i64,
    pub req_gpu_pct: i64,
    pub curve_cpu_mc: i64,
    pub curve_gpu_mc: i64,
    pub control: ControlState,
    pub valid_mask: u32,
    pub note: String,
}

pub const VALID_CPU_TEMP: u32 = 1 << 0;
pub const VALID_GPU_TEMP: u32 = 1 << 1;
pub const VALID_CPU_FAN: u32 = 1 << 2;
pub const VALID_GPU_FAN: u32 = 1 << 3;

/// Estado persistente do serviço (`state.toml`).
pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServiceState {
    pub version: u32,
    #[serde(default)]
    pub active_preset: Option<String>,
    /// Ajuste aplicado sem salvar ("Personalizado"). `Some` só quando o
    /// preset ativo é esse.
    #[serde(default)]
    pub fan_pair: Option<fans::FanPair>,
    /// Presets criados pelo usuário.
    #[serde(default)]
    pub custom_presets: Vec<fans::PresetInfo>,
    #[serde(default)]
    pub options: Options,
    /// `boot_id` da última partida em que o serviço subiu — serve para
    /// distinguir ligar o notebook de reiniciar só o serviço (opção
    /// "Aplicar o último preset ao ligar").
    #[serde(default)]
    pub boot_id: Option<String>,
}

fn ligado() -> bool {
    true
}

/// O que `GetOptions`/`SetOptions` trocam no barramento — só as
/// opções do cartão "Comportamento". As escolhas da M4 ficam fora:
/// mudá-las exige confirmação no hardware, coisa que `SetOptions`
/// não faz.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct BehaviorOptions {
    /// "Aplicar o último preset ao ligar".
    pub apply_preset_on_boot: bool,
    /// "Mostrar na bandeja".
    pub show_in_tray: bool,
    /// "Abrir com a tecla Nitro".
    pub nitro_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Options {
    /// De fábrica vem ligada. `apply_preset_on_start` de arquivos
    /// antigos é ignorado de propósito: a M4 gravava `false` por
    /// serialização, sem nunca ter pedido ao usuário — e o padrão de
    /// fábrica é ligado.
    #[serde(default = "ligado")]
    pub apply_preset_on_boot: bool,
    /// De fábrica vem ligada. `nitro_key_enabled` de arquivos
    /// antigos é ignorado pelo mesmo motivo.
    #[serde(default = "ligado")]
    pub nitro_key: bool,
    /// "Mostrar na bandeja" — de fábrica ligada.
    #[serde(default = "ligado")]
    pub show_in_tray: bool,
    /// Escolhas da M4, gravadas SÓ depois de confirmadas no hardware
    /// (regra: sem escolha guardada, o serviço não grava nada ao
    /// iniciar; com escolha diferente do lido, grava uma vez).
    /// Perfil e calibração nunca são guardados.
    #[serde(default)]
    pub battery_limit: Option<bool>,
    #[serde(default)]
    pub usb_charging: Option<i64>,
    #[serde(default)]
    pub keyboard_timeout: Option<bool>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            apply_preset_on_boot: true,
            nitro_key: true,
            show_in_tray: true,
            battery_limit: None,
            usb_charging: None,
            keyboard_timeout: None,
        }
    }
}

impl From<&Options> for BehaviorOptions {
    fn from(o: &Options) -> Self {
        Self {
            apply_preset_on_boot: o.apply_preset_on_boot,
            show_in_tray: o.show_in_tray,
            nitro_key: o.nitro_key,
        }
    }
}

impl Default for ServiceState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            active_preset: None,
            fan_pair: None,
            custom_presets: Vec::new(),
            options: Options::default(),
            boot_id: None,
        }
    }
}

/// Resultado do parse do arquivo de estado.
#[derive(Debug, Clone, PartialEq)]
pub enum StateParse {
    Ok(Box<ServiceState>),
    /// Versão mais nova que a nossa: usar o padrão e avisar.
    UnsupportedVersion(u32),
    /// Conteúdo inválido: usar o padrão e avisar.
    Corrupt,
}

/// Interpreta o conteúdo do `state.toml`. Não lê arquivo.
pub fn parse_state(content: &str) -> StateParse {
    match toml::from_str::<ServiceState>(content) {
        Ok(state) if state.version > STATE_VERSION => StateParse::UnsupportedVersion(state.version),
        Ok(state) => StateParse::Ok(Box::new(state)),
        Err(_) => StateParse::Corrupt,
    }
}

pub fn state_to_toml(state: &ServiceState) -> Result<String, toml::ser::Error> {
    toml::to_string_pretty(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_valida_na_faixa() {
        assert_eq!(check_temp_mc(58_000), Ok(58_000));
        assert_eq!(check_temp_mc(1_000), Ok(1_000));
        assert_eq!(check_temp_mc(115_000), Ok(115_000));
    }

    #[test]
    fn temp_invalida() {
        assert_eq!(check_temp_mc(0), Err(SensorError::OutOfRange));
        assert_eq!(check_temp_mc(-5_000), Err(SensorError::OutOfRange));
        assert_eq!(check_temp_mc(200_000), Err(SensorError::OutOfRange));
    }

    #[test]
    fn rpm_valido() {
        assert_eq!(check_fan_rpm(0), Ok(0));
        assert_eq!(check_fan_rpm(8_167), Ok(8_167));
        assert_eq!(check_fan_rpm(-1), Err(SensorError::OutOfRange));
    }

    #[test]
    fn duty_validacao() {
        assert_eq!(validate_duty_pct(0), Ok(0));
        assert_eq!(validate_duty_pct(20), Ok(20));
        assert_eq!(validate_duty_pct(100), Ok(100));
        assert!(validate_duty_pct(1).is_err());
        assert!(validate_duty_pct(19).is_err());
        assert!(validate_duty_pct(101).is_err());
        assert!(validate_duty_pct(-5).is_err());
    }

    #[test]
    fn gpu_dormindo_nao_e_defeito() {
        let r = classify_gpu_temp(Err(SensorError::ReadError), Some("suspended"));
        assert_eq!(r, GpuReading::Suspended);
    }

    #[test]
    fn gpu_acordada_com_erro_e_invalido() {
        let r = classify_gpu_temp(Err(SensorError::ReadError), Some("active"));
        assert_eq!(r, GpuReading::Invalid("falha de leitura"));
        let r = classify_gpu_temp(Err(SensorError::ReadError), None);
        assert_eq!(r, GpuReading::Invalid("falha de leitura"));
        let r = classify_gpu_temp(Ok(500_000), Some("active"));
        assert_eq!(r, GpuReading::Invalid("temperatura fora da faixa"));
    }

    #[test]
    fn gpu_valor_ok() {
        let r = classify_gpu_temp(Ok(49_000), Some("active"));
        assert_eq!(r, GpuReading::Value(49_000));
    }

    #[test]
    fn estado_parse_ok() {
        let p = parse_state("version = 1\n");
        assert_eq!(p, StateParse::Ok(Box::default()));
    }

    #[test]
    fn estado_parse_corrompido() {
        assert_eq!(parse_state("isto nao e toml {{{"), StateParse::Corrupt);
        assert_eq!(parse_state(""), StateParse::Corrupt);
    }

    #[test]
    fn estado_parse_versao_nova() {
        assert_eq!(
            parse_state("version = 99\n"),
            StateParse::UnsupportedVersion(99)
        );
    }

    #[test]
    fn estado_serializa() {
        let s = ServiceState::default();
        let t = state_to_toml(&s);
        assert!(t.is_ok());
        if let Ok(txt) = t {
            assert_eq!(parse_state(&txt), StateParse::Ok(Box::new(s)));
        }
    }

    // --- M4: validações e perfis permitidos ---

    /// Cada valor aceito e cada recusado da carga USB.
    #[test]
    fn m4_usb_so_0_10_20_30() {
        for v in [0, 10, 20, 30] {
            assert_eq!(validate_usb_charging(v), Ok(v));
        }
        for v in [-1, 1, 15, 40, 100] {
            assert!(validate_usb_charging(v).is_err(), "{v} aceito");
        }
    }

    /// Perfil permitido = lista do driver × fonte (armadilha 4):
    /// na bateria e sem saber a fonte, só Economia e Equilibrado.
    #[test]
    fn m4_perfis_permitidos_cruzam_com_a_fonte() {
        let choices: Vec<String> = ["low-power", "quiet", "balanced", "balanced-performance"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(allowed_profiles(&choices, Some(true)), choices);
        assert_eq!(
            allowed_profiles(&choices, Some(false)),
            vec!["low-power".to_string(), "balanced".to_string()]
        );
        // Sem saber a fonte também só valem os dois da bateria.
        assert_eq!(
            allowed_profiles(&choices, None),
            vec!["low-power".to_string(), "balanced".to_string()]
        );
    }

    /// Pedido fora da lista permitida é recusado com os permitidos no motivo.
    #[test]
    fn m4_perfil_fora_da_lista_e_recusado() {
        let allowed: Vec<String> = vec!["low-power".into(), "balanced".into()];
        assert!(validate_profile("balanced", &allowed).is_ok());
        assert!(validate_profile("low-power", &allowed).is_ok());
        let e = validate_profile("quiet", &allowed).unwrap_err();
        assert!(e.contains("low-power"), "motivo: {e}");
        assert!(validate_profile("", &allowed).is_err());
        assert!(validate_profile("performance", &allowed).is_err());
    }

    /// Estado da M3 (sem `options` nova) carrega com os campos vazios.
    /// Os nomes antigos `apply_preset_on_start`/`nitro_key_enabled`
    /// são ignorados: a M4 os gravava como `false` por serialização,
    /// sem perguntar — e de fábrica as duas opções vêm LIGADAS.
    #[test]
    fn m4_estado_da_m3_carrega() {
        let t =
            "version = 1\n\n[options]\napply_preset_on_start = false\nnitro_key_enabled = false\n";
        match parse_state(t) {
            StateParse::Ok(s) => {
                assert!(s.options.apply_preset_on_boot);
                assert!(s.options.nitro_key);
                assert!(s.options.show_in_tray);
                assert_eq!(s.options.battery_limit, None);
                assert_eq!(s.options.usb_charging, None);
                assert_eq!(s.options.keyboard_timeout, None);
            }
            outro => panic!("estado da M3 não carregou: {outro:?}"),
        }
    }

    /// A cópia de desligar nunca passa por cima de um arquivo que o
    /// usuário (ou outro programa) pôs no mesmo lugar.
    #[test]
    fn autostart_so_grava_no_que_e_nosso() {
        use std::io::{Error, ErrorKind};
        let nossa = autostart_hidden_copy("[Desktop Entry]\nExec=x\n");
        assert!(autostart_pode_gravar(&Ok(nossa)));
        assert!(autostart_pode_gravar(&Err(Error::from(
            ErrorKind::NotFound
        ))));
        assert!(!autostart_pode_gravar(&Ok("[Desktop Entry]\n".into())));
        assert!(!autostart_pode_gravar(&Err(Error::from(
            ErrorKind::PermissionDenied
        ))));
    }

    /// Item 18: arquivo antigo sem os campos novos carrega com os
    /// valores de fábrica (as três opções ligadas), e arquivo com as
    /// escolhas M4 escritas não as perde.
    #[test]
    fn m6_arquivo_antigo_sem_campos_novos() {
        let t = r#"version = 1
active_preset = "jogo"

[options]
battery_limit = true
usb_charging = 30
keyboard_timeout = false
"#;
        match parse_state(t) {
            StateParse::Ok(s) => {
                assert!(s.options.apply_preset_on_boot);
                assert!(s.options.nitro_key);
                assert!(s.options.show_in_tray);
                assert_eq!(s.options.battery_limit, Some(true));
                assert_eq!(s.options.usb_charging, Some(30));
                assert_eq!(s.options.keyboard_timeout, Some(false));
                assert_eq!(s.boot_id, None);
            }
            outro => panic!("não carregou: {outro:?}"),
        }
    }

    /// Item 18: arquivo novo (com os campos da M6) relido não perde
    /// nada — ida e volta do TOML conserva opções, preset e boot_id.
    #[test]
    fn m6_arquivo_novo_ida_e_volta() {
        let s = ServiceState {
            active_preset: Some("jogo".into()),
            options: Options {
                nitro_key: false,
                show_in_tray: false,
                ..Default::default()
            },
            boot_id: Some("abc-123".into()),
            ..Default::default()
        };
        let t = state_to_toml(&s).expect("serializa");
        match parse_state(&t) {
            StateParse::Ok(lido) => assert_eq!(*lido, s),
            outro => panic!("não carregou: {outro:?}"),
        }
    }

    /// Item 18: um arquivo NOVO (da M6) aberto pelo código da M4
    /// (90a545b) não perde preset nem escolhas. A prova usa uma cópia
    /// fiel do `ServiceState`/`Options` daquele commit — os campos que
    /// não existiam (`boot_id`, as três opções novas) são ignorados
    /// pelo serde; `FanPair`/`PresetInfo` são os mesmos tipos de hoje
    /// (`fans.rs` não mudou desde a M4). Se um dia a M4 ganhar
    /// `deny_unknown_fields`, este teste quebra — e tem que quebrar.
    #[test]
    fn m6_arquivo_novo_abre_no_codigo_da_m4() {
        // Cópia exata das structs de 90a545b (comentários removidos).
        #[derive(Debug, Serialize, Deserialize)]
        struct EstadoM4 {
            version: u32,
            #[serde(default)]
            active_preset: Option<String>,
            #[serde(default)]
            fan_pair: Option<fans::FanPair>,
            #[serde(default)]
            custom_presets: Vec<fans::PresetInfo>,
            #[serde(default)]
            options: OpcoesM4,
        }
        #[derive(Debug, Default, Serialize, Deserialize)]
        struct OpcoesM4 {
            #[serde(default)]
            battery_limit: Option<bool>,
            #[serde(default)]
            usb_charging: Option<i64>,
            #[serde(default)]
            keyboard_timeout: Option<bool>,
        }

        let mut s = ServiceState {
            active_preset: Some("jogo".into()),
            options: Options {
                apply_preset_on_boot: false,
                nitro_key: false,
                show_in_tray: true,
                battery_limit: Some(true),
                usb_charging: Some(30),
                keyboard_timeout: Some(false),
            },
            boot_id: Some("abc-123".into()),
            ..Default::default()
        };
        s.custom_presets.push(fans::PresetInfo {
            id: "meu".into(),
            name: "Meu".into(),
            builtin: false,
            pair: fans::FanPair {
                cpu: fans::FanSpec::fixed(55),
                gpu: fans::FanSpec {
                    mode: fans::MODE_CURVE.into(),
                    curve: vec![30, 35, 40, 45, 50, 60],
                    fixed_pct: 0,
                },
            },
        });
        let t = state_to_toml(&s).expect("serializa");

        let lido: EstadoM4 = toml::from_str(&t).expect("M4 não parseia arquivo novo");
        assert_eq!(lido.version, STATE_VERSION);
        assert_eq!(lido.active_preset.as_deref(), Some("jogo"));
        assert_eq!(lido.custom_presets.len(), 1);
        assert_eq!(lido.custom_presets[0].id, "meu");
        assert_eq!(lido.options.battery_limit, Some(true));
        assert_eq!(lido.options.usb_charging, Some(30));
        assert_eq!(lido.options.keyboard_timeout, Some(false));
    }
}
