use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nc_core::fans::{self, FanPair, PRESET_CUSTOM, PresetInfo};
use nc_core::{BehaviorOptions, DevNum, Devices, NITRO_KEY_CODE, ServiceState, Status};
pub use nc_core::{Telemetry, VALID_CPU_FAN, VALID_CPU_TEMP, VALID_GPU_FAN, VALID_GPU_TEMP};
use nc_hw::SysfsHw;
use zbus::message::Header;
use zbus::names::UniqueName;
use zbus::{Variant, fdo, interface, object_server::SignalEmitter};

use crate::control::{self, Control};
use crate::state as stfile;

/// Ação polkit que guarda todos os métodos de escrita. Só o usuário da
/// sessão ativa do notebook pode chamar (policy do packaging).
const POLKIT_ACTION: &str = "org.nitrocontrol.control";

pub struct DaemonIface {
    pub hw: Arc<SysfsHw>,
    pub state: Arc<Mutex<ServiceState>>,
    pub ctl: Arc<Mutex<Control>>,
    pub state_dir: PathBuf,
    /// `false` no modo de desenvolvimento (`--session-bus`): sem
    /// barramento do sistema não há polkit e todo pedido é aceito.
    pub polkit: bool,
    /// `true` nos modos de teste (`--session-bus`/`--test-bus`): habilita
    /// `TestNitroKey`, que emite o sinal da tecla sem ler `/dev/input`
    /// (o teste 19/21 dispara a tecla por aqui).
    pub test_mode: bool,
    /// Opção "Abrir com a tecla Nitro" vista pela thread da tecla —
    /// `SetOptions` atualiza aqui e o dispositivo fecha na hora.
    pub nitro_enabled: Arc<std::sync::atomic::AtomicBool>,
}

impl DaemonIface {
    fn collect_status(&self) -> Status {
        let hw = &self.hw;
        let driver_present = hw.driver_present();
        let driver_version = hw.driver_version().unwrap_or_default();
        let mut sensors = Vec::new();
        if let Ok(dir) = hw.hwmon_acer_dir() {
            for (file, nome) in [
                ("temp1_input", "cpu_temp"),
                ("temp2_input", "gpu_temp"),
                ("fan1_input", "cpu_fan"),
                ("fan2_input", "gpu_fan"),
            ] {
                if dir.join(file).exists() {
                    sensors.push(nome.to_string());
                }
            }
        }
        let (preset, protection) = self
            .ctl
            .lock()
            .map(|c| (c.preset_name.clone(), c.protection))
            .unwrap_or_default();
        // A situação do controle viaja em `Telemetry.control` (M3) —
        // não mais como recurso na lista.
        let features: Vec<String> = hw
            .control_features()
            .iter()
            .map(|s| s.to_string())
            .collect();
        Status {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            driver_present,
            driver_version,
            driver_note: hw.driver_note(),
            sensors,
            features,
            preset,
            protection_active: protection,
            power_source: match hw.ac_online() {
                Ok(true) => "ac".to_string(),
                Ok(false) => "battery".to_string(),
                Err(_) => "unknown".to_string(),
            },
            power_profile: hw.platform_profile().unwrap_or_default(),
            profile_choices: hw.profile_choices().unwrap_or_default(),
            nitro_key_code: NITRO_KEY_CODE,
            nvidia_runtime: hw
                .nvidia_runtime_status()
                .unwrap_or_else(|_| "unknown".to_string()),
        }
    }

    /// Guarda de escrita: no barramento do sistema, só passa com o
    /// polkit autorizando o remetente (sessão ativa). Sem autorização o
    /// pedido morre aqui — nunca chega ao hardware.
    /// Guarda do DAMX (regra 8): com o controle desligado, métodos de
    /// escrita são recusados com o motivo do DESIGN.md.
    fn check_damx(&self) -> Result<(), fdo::Error> {
        if let Ok(c) = self.ctl.lock()
            && let Some(motivo) = c.write_block_reason()
        {
            return Err(fdo::Error::AccessDenied(motivo.into()));
        }
        Ok(())
    }

    async fn authorize(
        &self,
        conn: &zbus::Connection,
        header: &Header<'_>,
    ) -> Result<(), fdo::Error> {
        self.check_damx()?;
        self.authorize_polkit(conn, header).await
    }

    /// Só o polkit — para `SetOptions`, que não grava no hardware e
    /// por isso não passa pela guarda do DAMX.
    async fn authorize_polkit(
        &self,
        conn: &zbus::Connection,
        header: &Header<'_>,
    ) -> Result<(), fdo::Error> {
        if !self.polkit {
            return Ok(());
        }
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("sem remetente".into()))?;
        match check_polkit(conn, sender).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(fdo::Error::AccessDenied(
                "polkit negou o controle do hardware".into(),
            )),
            Err(e) => Err(fdo::Error::AccessDenied(format!(
                "polkit indisponível: {e}"
            ))),
        }
    }

    /// Grava o estado em disco; falha vira erro do método, não panic.
    fn persist(&self) -> Result<(), fdo::Error> {
        let st = self
            .state
            .lock()
            .map_err(|e| fdo::Error::Failed(format!("estado: {e}")))?;
        stfile::save_state(&self.state_dir, &st).map_err(fdo::Error::Failed)
    }
}

/// `CheckAuthorization` na autoridade do polkit, pelo nome do remetente
/// no barramento (subject `system-bus-name`).
async fn check_polkit(conn: &zbus::Connection, sender: &UniqueName<'_>) -> zbus::Result<bool> {
    let mut subject_attrs: HashMap<String, Variant> = HashMap::new();
    subject_attrs.insert("name".to_string(), Variant::from(sender.as_str()));
    let details: HashMap<String, String> = HashMap::new();
    let reply = conn
        .call_method(
            Some("org.freedesktop.PolicyKit1"),
            "/org/freedesktop/PolicyKit1/Authority",
            // A interface é ".Authority" — com o nome errado todo
            // pedido de escrita era negado.
            Some("org.freedesktop.PolicyKit1.Authority"),
            "CheckAuthorization",
            &(
                ("system-bus-name", subject_attrs),
                POLKIT_ACTION,
                details,
                0u32,
                "",
            ),
        )
        .await?;
    let (authorized, _challenge, _details): (bool, bool, HashMap<String, String>) =
        reply.body().deserialize()?;
    Ok(authorized)
}

#[interface(name = "org.nitrocontrol.Daemon1")]
impl DaemonIface {
    async fn get_status(&self) -> Status {
        self.collect_status()
    }

    /// Ajuste atualmente aplicado (o que está no `FanController`).
    async fn get_fan_config(&self) -> FanPair {
        self.ctl
            .lock()
            .map(|c| c.fc.config().clone())
            .unwrap_or_else(|_| FanPair {
                cpu: nc_core::fans::FanSpec::auto(),
                gpu: nc_core::fans::FanSpec::auto(),
            })
    }

    /// Presets de fábrica + salvos pelo usuário.
    async fn list_presets(&self) -> Vec<PresetInfo> {
        self.state
            .lock()
            .map(|st| control::all_presets(&st))
            .unwrap_or_else(|_| fans::builtin_presets())
    }

    /// Aplica um preset conhecido (id ou nome). Validação do par já
    /// veio de fábrica ou do `save_preset`.
    async fn set_preset(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        let found = {
            let st = self
                .state
                .lock()
                .map_err(|e| fdo::Error::Failed(format!("estado: {e}")))?;
            control::all_presets(&st)
                .into_iter()
                .find(|p| p.id == id || p.name == id)
                .map(|p| (p.pair, p.name, p.id))
        };
        let Some((pair, name, pid)) = found else {
            return Err(fdo::Error::InvalidArgs(format!(
                "preset desconhecido: {id}"
            )));
        };
        pair.validate().map_err(fdo::Error::InvalidArgs)?;
        if let Ok(mut c) = self.ctl.lock() {
            c.apply(pair, name.clone());
        }
        if let Ok(mut st) = self.state.lock() {
            st.active_preset = Some(pid);
            st.fan_pair = None;
        }
        self.persist()?;
        let _ = emitter.state_changed(&format!("preset={name}")).await;
        Ok(())
    }

    /// Ajuste aplicado sem salvar: o preset ativo vira "Personalizado".
    async fn set_fan_config(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        pair: FanPair,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        pair.validate().map_err(fdo::Error::InvalidArgs)?;
        if let Ok(mut c) = self.ctl.lock() {
            c.apply(pair.clone(), PRESET_CUSTOM.to_string());
        }
        if let Ok(mut st) = self.state.lock() {
            st.active_preset = Some(PRESET_CUSTOM.to_string());
            st.fan_pair = Some(pair);
        }
        self.persist()?;
        let _ = emitter.state_changed("preset=Personalizado").await;
        Ok(())
    }

    /// Salva o ajuste como preset novo (ou substitui um personalizado
    /// de mesmo nome). Presets de fábrica não podem ser sobrescritos.
    async fn save_preset(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        name: String,
        pair: FanPair,
    ) -> Result<String, fdo::Error> {
        self.authorize(conn, &header).await?;
        pair.validate().map_err(fdo::Error::InvalidArgs)?;
        let name = name.trim().to_string();
        // Item 17: recusa "Personalizado", id vazio ("!!!") e nome de
        // fábrica com outra caixa ou sem acento.
        fans::preset_name_ok(&name).map_err(fdo::Error::InvalidArgs)?;
        let id = format!("custom:{}", slug(&name));
        {
            let mut st = self
                .state
                .lock()
                .map_err(|e| fdo::Error::Failed(format!("estado: {e}")))?;
            st.custom_presets.retain(|p| p.id != id && p.name != name);
            st.custom_presets.push(PresetInfo {
                id: id.clone(),
                name: name.clone(),
                builtin: false,
                pair,
            });
        }
        self.persist()?;
        let _ = emitter.state_changed(&format!("presets+{name}")).await;
        Ok(id)
    }

    /// Apaga preset do usuário. Se ele estiver ativo, volta ao
    /// Automático. Presets de fábrica não podem ser apagados.
    async fn delete_preset(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        let mut revert = false;
        {
            let mut st = self
                .state
                .lock()
                .map_err(|e| fdo::Error::Failed(format!("estado: {e}")))?;
            if fans::builtin_presets().iter().any(|p| p.id == id) {
                return Err(fdo::Error::InvalidArgs(format!(
                    "{id} é de fábrica e não pode ser apagado"
                )));
            }
            let antes = st.custom_presets.len();
            st.custom_presets.retain(|p| p.id != id);
            if st.custom_presets.len() == antes {
                return Err(fdo::Error::InvalidArgs(format!(
                    "preset desconhecido: {id}"
                )));
            }
            if st.active_preset.as_deref() == Some(id.as_str()) {
                st.active_preset = None;
                st.fan_pair = None;
                revert = true;
            }
        }
        if revert {
            let (pair, name) = control::initial_config(&ServiceState::default());
            if let Ok(mut c) = self.ctl.lock() {
                c.apply(pair, name);
            }
        }
        self.persist()?;
        let _ = emitter.state_changed(&format!("presets-{id}")).await;
        Ok(())
    }

    // --- M4: bateria, teclado e perfil ---
    // Todas as escritas passam pelo polkit e pela guarda do DAMX
    // (`authorize`). Limite/USB/teclado só são guardados no
    // `state.toml` DEPOIS de confirmados no hardware; perfil e
    // calibração nunca são guardados.

    /// Estado dos arquivos de controle que não são ventoinha, lido e
    /// mantido pelo serviço (regra 2 — a janela nunca lê `$NS`).
    async fn get_devices(&self) -> Devices {
        self.ctl
            .lock()
            .map(|c| c.dev.snapshot())
            .unwrap_or_else(|_| Devices {
                battery_limit: DevNum::unknown("serviço indisponível"),
                usb_charging: DevNum::unknown("serviço indisponível"),
                keyboard_timeout: DevNum::unknown("serviço indisponível"),
                calibrating: DevNum::unknown("serviço indisponível"),
                profile: String::new(),
                profile_reason: "serviço indisponível".into(),
                allowed_profiles: Vec::new(),
                power_source: "unknown".into(),
            })
    }

    /// Limite de 80% de carga. Recusado durante a calibração.
    async fn set_battery_limit(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        on: bool,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        crate::lock(&self.ctl)
            .set_battery_limit(&self.hw, on)
            .map_err(fdo::Error::Failed)?;
        // Confirmado: agora sim a escolha é guardada.
        crate::lock(&self.state).options.battery_limit = Some(on);
        self.persist()?;
        let _ = emitter.state_changed(&format!("battery_limit={on}")).await;
        Ok(())
    }

    /// Carga USB com o notebook desligado: 0, 10, 20 ou 30.
    async fn set_usb_charging(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        level: i64,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        nc_core::validate_usb_charging(level).map_err(fdo::Error::InvalidArgs)?;
        crate::lock(&self.ctl)
            .set_usb_charging(&self.hw, level)
            .map_err(fdo::Error::Failed)?;
        crate::lock(&self.state).options.usb_charging = Some(level);
        self.persist()?;
        let _ = emitter.state_changed(&format!("usb={level}")).await;
        Ok(())
    }

    /// Apagar a luz do teclado após ~30 s.
    async fn set_keyboard_timeout(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        on: bool,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        crate::lock(&self.ctl)
            .set_keyboard_timeout(&self.hw, on)
            .map_err(fdo::Error::Failed)?;
        crate::lock(&self.state).options.keyboard_timeout = Some(on);
        self.persist()?;
        let _ = emitter.state_changed(&format!("kbd_timeout={on}")).await;
        Ok(())
    }

    /// Perfil de energia: só vale o que a lista permitida AGORA tem
    /// (lista do driver × fonte lida na hora — armadilha 4). Nunca é
    /// guardado. O preset das ventoinhas é reaplicado no ciclo
    /// seguinte ao pedido, com sucesso ou não (regra 9 — o driver
    /// zera o `fan_speed`).
    async fn set_power_profile(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        name: String,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        let choices = self
            .hw
            .profile_choices()
            .map_err(|e| fdo::Error::Failed(format!("perfis do driver ilegíveis: {e}")))?;
        let on_ac = self.hw.ac_online().ok();
        let allowed = nc_core::allowed_profiles(&choices, on_ac);
        if choices.contains(&name) && !allowed.contains(&name) {
            return Err(fdo::Error::InvalidArgs(
                "Este perfil só funciona com o notebook na tomada.".into(),
            ));
        }
        nc_core::validate_profile(&name, &allowed).map_err(fdo::Error::InvalidArgs)?;
        crate::lock(&self.ctl)
            .set_power_profile(&self.hw, &name)
            .map_err(fdo::Error::Failed)?;
        let _ = emitter.state_changed(&format!("profile={name}")).await;
        Ok(())
    }

    /// Começa a calibração — só na tomada, com bateria presente e sem
    /// outra em andamento. Nunca guardada.
    async fn start_calibration(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        crate::lock(&self.ctl)
            .start_calibration(&self.hw)
            .map_err(fdo::Error::Failed)?;
        let _ = emitter.state_changed("calibracao=inicio").await;
        Ok(())
    }

    /// Para a calibração — gravar 0 sempre pode.
    async fn stop_calibration(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), fdo::Error> {
        self.authorize(conn, &header).await?;
        crate::lock(&self.ctl)
            .stop_calibration(&self.hw)
            .map_err(fdo::Error::Failed)?;
        let _ = emitter.state_changed("calibracao=fim").await;
        Ok(())
    }

    /// Opções do cartão "Comportamento" (M6). Leitura livre.
    async fn get_options(&self) -> BehaviorOptions {
        self.state
            .lock()
            .map(|st| BehaviorOptions::from(&st.options))
            .unwrap_or_else(|_| BehaviorOptions::from(&nc_core::Options::default()))
    }

    /// Grava as opções do cartão. Passa pelo polkit como os outros
    /// métodos que gravam, mas NÃO pela guarda do DAMX: nada aqui
    /// toca em `/sys` — a ventoinha continua intocada.
    async fn set_options(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        opt: BehaviorOptions,
    ) -> Result<(), fdo::Error> {
        self.authorize_polkit(conn, &header).await?;
        {
            let mut st = self
                .state
                .lock()
                .map_err(|e| fdo::Error::Failed(format!("estado: {e}")))?;
            st.options.apply_preset_on_boot = opt.apply_preset_on_boot;
            st.options.show_in_tray = opt.show_in_tray;
            st.options.nitro_key = opt.nitro_key;
        }
        self.nitro_enabled
            .store(opt.nitro_key, std::sync::atomic::Ordering::Relaxed);
        self.persist()?;
        let _ = emitter
            .state_changed(&format!(
                "options=preset_boot={} bandeja={} tecla={}",
                opt.apply_preset_on_boot, opt.show_in_tray, opt.nitro_key
            ))
            .await;
        Ok(())
    }

    /// Só nos modos de teste: emite `NitroKeyPressed` como se a tecla
    /// tivesse sido apertada — o sinal sai com o nome do serviço, como
    /// na vida real, sem tocar em `/dev/input` (a tecla real é da
    /// Parte B). Fora do modo de teste, recusa.
    async fn test_nitro_key(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), fdo::Error> {
        if !self.test_mode {
            return Err(fdo::Error::AccessDenied(
                "método só existe no modo de teste".into(),
            ));
        }
        emitter
            .nitro_key_pressed()
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    /// Aperto da tecla Nitro — sem conteúdo, por desenho.
    #[zbus(signal)]
    async fn nitro_key_pressed(signal_emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Sinal de telemetria, emitido pelo laço a cada segundo.
    #[zbus(signal)]
    async fn telemetry(signal_emitter: &SignalEmitter<'_>, data: &Telemetry) -> zbus::Result<()>;

    /// Mudança de estado observada no ciclo ou por um método
    /// (preset, proteção, perfil, fonte, `fan_speed` externo).
    #[zbus(signal)]
    async fn state_changed(signal_emitter: &SignalEmitter<'_>, what: &str) -> zbus::Result<()>;
}

/// Slug simples para id de preset: minúsculas, só letras, dígitos e `-`.
fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    s.split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Emite o sinal Telemetry. Falha vira erro de retorno, nunca panic.
pub async fn emit_telemetry(conn: &zbus::Connection, data: &Telemetry) -> zbus::Result<()> {
    let iface = conn
        .object_server()
        .interface::<_, DaemonIface>(nc_core::OBJECT_PATH)
        .await?;
    iface.signal_emitter().telemetry(data).await
}

/// Emite o sinal StateChanged com uma frase do que mudou.
pub async fn emit_state_changed(conn: &zbus::Connection, what: &str) -> zbus::Result<()> {
    let iface = conn
        .object_server()
        .interface::<_, DaemonIface>(nc_core::OBJECT_PATH)
        .await?;
    iface.signal_emitter().state_changed(what).await
}

/// Emite o sinal NitroKeyPressed (sem conteúdo).
pub async fn emit_nitro_key(conn: &zbus::Connection) -> zbus::Result<()> {
    let iface = conn
        .object_server()
        .interface::<_, DaemonIface>(nc_core::OBJECT_PATH)
        .await?;
    iface.signal_emitter().nitro_key_pressed().await
}
