#![forbid(unsafe_code)]

//! Leitura do hardware via sysfs. Caminhos de `/sys` existem só aqui.
//! A raiz entra pelo construtor: em testes aponta para uma pasta temporária,
//! que é o nosso hardware falso — nenhum teste toca o `/sys` real.

pub mod write;

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// `lock` que sobrevive a mutex envenenado: recupera o guard em vez
/// de derrubar o serviço — uma thread em panic não pode impedir o
/// `0,0` da parada segura.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pasta de controle do driver, relativa à raiz de sysfs.
pub const NITRO_SENSE_REL: &str =
    "sys/module/linuwu_sense/drivers/platform:acer-wmi/acer-wmi/nitro_sense";
/// Endereço PCI da NVIDIA, medido na M0.
pub const NVIDIA_PCI_REL: &str = "sys/bus/pci/devices/0000:01:00.0/power/runtime_status";

/// Arquivos de controle que o driver pode expor em `$NS`.
/// A existência é conferida por `exists()`, nunca por leitura:
/// ler `backlight_timeout` gera linha no log do kernel.
pub const CONTROL_FILES: &[&str] = &[
    "fan_speed",
    "battery_limiter",
    "battery_calibration",
    "usb_charging",
    "backlight_timeout",
];

#[derive(Debug)]
pub enum HwError {
    Missing(PathBuf),
    Io(PathBuf, io::Error),
    Parse(PathBuf, String),
}

impl fmt::Display for HwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HwError::Missing(p) => write!(f, "{}: não existe", p.display()),
            HwError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            HwError::Parse(p, c) => write!(f, "{}: valor inesperado {c:?}", p.display()),
        }
    }
}

impl std::error::Error for HwError {}

/// Acesso ao hardware pela árvore de sysfs abaixo de `root`.
/// `root` é `/` no serviço real e uma pasta temporária em testes e na
/// simulação de ausência de driver.
pub struct SysfsHw {
    root: PathBuf,
    acer_dir: Mutex<Option<PathBuf>>,
    coretemp_dir: Mutex<Option<PathBuf>>,
    read_cache: Mutex<HashMap<PathBuf, (Instant, String)>>,
}

impl SysfsHw {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            acer_dir: Mutex::new(None),
            coretemp_dir: Mutex::new(None),
            read_cache: Mutex::new(HashMap::new()),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn nitro_sense_dir(&self) -> PathBuf {
        self.path(NITRO_SENSE_REL)
    }

    /// O driver está carregado se a pasta de controle existe.
    pub fn driver_present(&self) -> bool {
        self.nitro_sense_dir().is_dir()
    }

    /// Motivo quando o driver não está presente.
    pub fn driver_note(&self) -> String {
        if self.driver_present() {
            String::new()
        } else {
            format!(
                "pasta {} ausente; driver não encontrado",
                self.nitro_sense_dir().display()
            )
        }
    }

    fn read_trimmed(&self, path: &Path) -> Result<String, HwError> {
        match fs::read_to_string(path) {
            Ok(s) => Ok(s.trim_end_matches('\n').to_string()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(HwError::Missing(path.to_path_buf()))
            }
            Err(e) => Err(HwError::Io(path.to_path_buf(), e)),
        }
    }

    fn read_i64(&self, path: &Path) -> Result<i64, HwError> {
        let s = self.read_trimmed(path)?;
        s.parse::<i64>()
            .map_err(|_| HwError::Parse(path.to_path_buf(), s))
    }

    /// `read_trimmed` com cache de `ttl` por caminho. Leituras sysfs que
    /// passam por ACPI/WMI/EC custam de ~0,5 a ~21 ms de kernel cada;
    /// o cache só serve para quem detecta mudança, não para quem precisa
    /// do valor instantâneo. Erros não são cacheados.
    fn read_trimmed_cached(&self, path: &Path, ttl: Duration) -> Result<String, HwError> {
        {
            let cache = lock(&self.read_cache);
            if let Some((t, s)) = cache.get(path)
                && t.elapsed() < ttl
            {
                return Ok(s.clone());
            }
        }
        let s = self.read_trimmed(path)?;
        lock(&self.read_cache).insert(path.to_path_buf(), (Instant::now(), s.clone()));
        Ok(s)
    }

    /// Versão do driver (`$NS/version`). Falha se o driver não existe.
    pub fn driver_version(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.nitro_sense_dir().join("version"))
    }

    /// Último `cpu,gpu` pedido ao driver (`$NS/fan_speed`). É leitura de
    /// registro, não medida real: serve para notar mudança externa.
    pub fn fan_speed_pct(&self) -> Result<(u8, u8), HwError> {
        let path = self.nitro_sense_dir().join("fan_speed");
        let s = self.read_trimmed(&path)?;
        let mut it = s.split(',');
        let parse_one = |v: Option<&str>| -> Option<u8> { v?.parse::<u8>().ok() };
        match (parse_one(it.next()), parse_one(it.next()), it.next()) {
            (Some(c), Some(g), None) => Ok((c, g)),
            _ => Err(HwError::Parse(path, s)),
        }
    }

    /// Quais controles o driver expõe neste modelo, por existência do arquivo.
    pub fn control_features(&self) -> Vec<&'static str> {
        CONTROL_FILES
            .iter()
            .copied()
            .filter(|f| self.nitro_sense_dir().join(f).exists())
            .collect()
    }

    /// Pasta do hwmon de nome `acer`. O número muda a cada boot:
    /// procura pelo conteúdo de `name`.
    pub fn hwmon_acer_dir(&self) -> Result<PathBuf, HwError> {
        self.hwmon_named_dir("acer")
    }

    /// Pasta do hwmon chamado `want`, procurada pelo arquivo `name`.
    fn hwmon_named_dir(&self, want: &str) -> Result<PathBuf, HwError> {
        let base = self.path("sys/class/hwmon");
        let entries = fs::read_dir(&base).map_err(|e| HwError::Io(base.clone(), e))?;
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            match self.read_trimmed(&dir.join("name")) {
                Ok(name) if name == want => return Ok(dir),
                _ => continue,
            }
        }
        Err(HwError::Missing(
            base.join(format!("hwmon*/name=='{want}'")),
        ))
    }

    /// Lê `file` do hwmon de nome `want`, com a pasta cacheada em
    /// `slot`. Uma leitura falha limpa o cache e resolve de novo,
    /// cobrindo hwmon renumerado ou descarregado em execução.
    fn hwmon_named_i64(
        &self,
        slot: &Mutex<Option<PathBuf>>,
        want: &str,
        file: &str,
    ) -> Result<i64, HwError> {
        if let Some(dir) = lock(slot).clone()
            && let Ok(v) = self.read_i64(&dir.join(file))
        {
            return Ok(v);
        }
        *lock(slot) = None;
        let dir = self.hwmon_named_dir(want)?;
        let v = self.read_i64(&dir.join(file))?;
        *lock(slot) = Some(dir);
        Ok(v)
    }

    fn hwmon_i64(&self, file: &str) -> Result<i64, HwError> {
        self.hwmon_named_i64(&self.acer_dir, "acer", file)
    }

    /// Temperatura da CPU (`temp1_input`), em milésimos de grau.
    pub fn cpu_temp_mc(&self) -> Result<i64, HwError> {
        self.hwmon_i64("temp1_input")
    }

    /// Temperatura da CPU pelo `coretemp` (`temp1_input` do pacote).
    /// Segunda fonte da regra 3: a proteção usa a maior entre `acer`
    /// e `coretemp`.
    pub fn coretemp_mc(&self) -> Result<i64, HwError> {
        self.hwmon_named_i64(&self.coretemp_dir, "coretemp", "temp1_input")
    }

    /// Temperatura da GPU (`temp2_input`), em milésimos de grau.
    /// `temp3_input` existe mas não tem significado conhecido: não é lida.
    pub fn gpu_temp_mc(&self) -> Result<i64, HwError> {
        self.hwmon_i64("temp2_input")
    }

    /// Rotação da ventoinha da CPU (`fan1_input`), em RPM.
    pub fn cpu_fan_rpm(&self) -> Result<i64, HwError> {
        self.hwmon_i64("fan1_input")
    }

    /// Rotação da ventoinha da GPU (`fan2_input`), em RPM.
    pub fn gpu_fan_rpm(&self) -> Result<i64, HwError> {
        self.hwmon_i64("fan2_input")
    }

    /// Perfil de energia ativo.
    pub fn platform_profile(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.path("sys/firmware/acpi/platform_profile"))
    }

    /// Perfis oferecidos no momento. A lista é a mesma na tomada e na
    /// bateria (medido na M0); a recusa só aparece na escrita.
    pub fn profile_choices(&self) -> Result<Vec<String>, HwError> {
        let s = self.read_trimmed(&self.path("sys/firmware/acpi/platform_profile_choices"))?;
        Ok(s.split_whitespace().map(str::to_string).collect())
    }

    /// `true` na tomada, `false` na bateria.
    pub fn ac_online(&self) -> Result<bool, HwError> {
        match self.read_i64(&self.path("sys/class/power_supply/ACAD/online"))? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(HwError::Parse(
                self.path("sys/class/power_supply/ACAD/online"),
                v.to_string(),
            )),
        }
    }

    /// `ac_online` com cache de `ttl`: a leitura crua custa ~21 ms de
    /// kernel por chamada no ANV15-51 (ACPI `_PSR`), o que sozinho
    /// passaria de 1% de CPU por segundo. Erros não são cacheados.
    pub fn ac_online_cached(&self, ttl: Duration) -> Result<bool, HwError> {
        let p = self.path("sys/class/power_supply/ACAD/online");
        match self.read_trimmed_cached(&p, ttl)?.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            s => Err(HwError::Parse(p, s.to_string())),
        }
    }

    /// `fan_speed_pct` com cache de `ttl`, para detecção de mudança.
    /// A leitura passa pelo driver (WMI→EC) e custa ~1 ms de kernel.
    pub fn fan_speed_pct_cached(&self, ttl: Duration) -> Result<(u8, u8), HwError> {
        let path = self.nitro_sense_dir().join("fan_speed");
        let s = self.read_trimmed_cached(&path, ttl)?;
        let mut it = s.split(',');
        let parse_one = |v: Option<&str>| -> Option<u8> { v?.parse::<u8>().ok() };
        match (parse_one(it.next()), parse_one(it.next()), it.next()) {
            (Some(c), Some(g), None) => Ok((c, g)),
            _ => Err(HwError::Parse(path, s)),
        }
    }

    /// `platform_profile` com cache de `ttl`, para detecção de mudança.
    pub fn platform_profile_cached(&self, ttl: Duration) -> Result<String, HwError> {
        self.read_trimmed_cached(&self.path("sys/firmware/acpi/platform_profile"), ttl)
    }

    /// `runtime_status` da NVIDIA: `active`, `suspended` etc.
    /// Leitura via sysfs não acorda a placa.
    pub fn nvidia_runtime_status(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.path(NVIDIA_PCI_REL))
    }

    /// Nome do produto (`dmi/id/product_name`), para a tela "Este notebook".
    pub fn product_name(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.path("sys/class/dmi/id/product_name"))
    }

    /// Versão do BIOS (`dmi/id/bios_version`), para "Estado do controle".
    pub fn bios_version(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.path("sys/class/dmi/id/bios_version"))
    }

    /// Carga atual da bateria em porcentagem (`BAT1/capacity`).
    pub fn battery_capacity_pct(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/capacity"))
    }

    /// Estado da bateria (`BAT1/status`): `Charging`, `Discharging`, `Full`...
    pub fn battery_status(&self) -> Result<String, HwError> {
        self.read_trimmed(&self.path("sys/class/power_supply/BAT1/status"))
    }

    /// `true` se o limite de 80% de carga está ativo (`$NS/battery_limiter`).
    /// Legível pelo grupo `linuwu_sense`; sem efeito colateral.
    /// Cada leitura gera linha no log do kernel: só o serviço lê, e com
    /// a cadência do ARQUITETURA — a janela nunca lê este arquivo.
    pub fn battery_limiter(&self) -> Result<bool, HwError> {
        self.read_onoff("battery_limiter")
    }

    /// `true` se uma calibração está em andamento (`$NS/battery_calibration`).
    /// É o arquivo que manda — o estado sobrevive a reinício do serviço.
    pub fn battery_calibration(&self) -> Result<bool, HwError> {
        self.read_onoff("battery_calibration")
    }

    /// Nível de carga USB com o notebook desligado (`$NS/usb_charging`).
    /// O driver pode devolver `-1` = "valor desconhecido", publicado
    /// como está para a janela mostrar "Não foi possível ler".
    pub fn usb_charging(&self) -> Result<i64, HwError> {
        self.read_i64(&self.nitro_sense_dir().join("usb_charging"))
    }

    /// `true` se o teclado apaga após ~30 s (`$NS/backlight_timeout`).
    /// **Ler este arquivo gera linha no log do kernel** — o serviço lê
    /// só nos momentos da regra (início, após gravação, volta de
    /// suspensão e troca de fonte), nunca em ciclo.
    pub fn backlight_timeout(&self) -> Result<bool, HwError> {
        self.read_onoff("backlight_timeout")
    }

    fn read_onoff(&self, name: &str) -> Result<bool, HwError> {
        let p = self.nitro_sense_dir().join(name);
        match self.read_trimmed(&p)?.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            s => Err(HwError::Parse(p, s.to_string())),
        }
    }

    /// Capacidade de carga atual de projeto (`BAT1/charge_full`, µAh).
    pub fn battery_charge_full_uah(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/charge_full"))
    }

    /// Capacidade de projeto de fábrica (`BAT1/charge_full_design`, µAh).
    pub fn battery_charge_full_design_uah(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/charge_full_design"))
    }

    /// Ciclos completos de carga (`BAT1/cycle_count`).
    pub fn battery_cycle_count(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/cycle_count"))
    }

    /// Corrente instantânea (`BAT1/current_now`, µA). Use só o
    /// valor absoluto: a direção vem de `BAT1/status`.
    pub fn battery_current_now_ua(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/current_now"))
    }

    /// Tensão instantânea (`BAT1/voltage_now`, µV).
    pub fn battery_voltage_now_uv(&self) -> Result<i64, HwError> {
        self.read_i64(&self.path("sys/class/power_supply/BAT1/voltage_now"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Monta uma árvore de sysfs falsa numa pasta temporária.
    struct FakeRoot {
        dir: PathBuf,
    }

    impl FakeRoot {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-hw-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            fs::create_dir_all(&dir).expect("cria pasta de teste");
            Self { dir }
        }

        fn write(&self, rel: &str, content: &str) {
            let p = self.dir.join(rel);
            fs::create_dir_all(p.parent().expect("pai existe")).expect("cria pais");
            fs::write(&p, content).expect("escreve arquivo falso");
        }

        fn hw(&self) -> SysfsHw {
            SysfsHw::new(self.dir.clone())
        }
    }

    impl Drop for FakeRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Árvore mínima igual à do notebook medido na M0.
    fn root_completo() -> FakeRoot {
        let f = FakeRoot::new();
        f.write(&format!("{NITRO_SENSE_REL}/version"), "25.701\n");
        f.write(&format!("{NITRO_SENSE_REL}/fan_speed"), "0,0\n");
        f.write(&format!("{NITRO_SENSE_REL}/battery_limiter"), "1\n");
        f.write(&format!("{NITRO_SENSE_REL}/battery_calibration"), "0\n");
        f.write(&format!("{NITRO_SENSE_REL}/usb_charging"), "10\n");
        f.write(&format!("{NITRO_SENSE_REL}/backlight_timeout"), "1\n");
        f.write("sys/class/hwmon/hwmon4/name", "acer\n");
        f.write("sys/class/hwmon/hwmon4/temp1_input", "58000\n");
        f.write("sys/class/hwmon/hwmon4/temp2_input", "49000\n");
        f.write("sys/class/hwmon/hwmon4/temp3_input", "54000\n");
        f.write("sys/class/hwmon/hwmon4/fan1_input", "2998\n");
        f.write("sys/class/hwmon/hwmon4/fan2_input", "2579\n");
        f.write("sys/class/hwmon/hwmon5/name", "coretemp\n");
        f.write("sys/firmware/acpi/platform_profile", "balanced\n");
        f.write(
            "sys/firmware/acpi/platform_profile_choices",
            "low-power quiet balanced balanced-performance\n",
        );
        f.write("sys/class/power_supply/ACAD/online", "1\n");
        f.write(NVIDIA_PCI_REL, "active\n");
        f
    }

    #[test]
    fn leituras_ok() {
        let f = root_completo();
        let hw = f.hw();
        assert!(hw.driver_present());
        assert_eq!(hw.driver_version().unwrap(), "25.701");
        assert_eq!(hw.fan_speed_pct().unwrap(), (0, 0));
        assert_eq!(hw.cpu_temp_mc().unwrap(), 58_000);
        assert_eq!(hw.gpu_temp_mc().unwrap(), 49_000);
        assert_eq!(hw.cpu_fan_rpm().unwrap(), 2_998);
        assert_eq!(hw.gpu_fan_rpm().unwrap(), 2_579);
        assert_eq!(hw.platform_profile().unwrap(), "balanced");
        assert_eq!(
            hw.profile_choices().unwrap(),
            vec!["low-power", "quiet", "balanced", "balanced-performance"]
        );
        assert!(hw.ac_online().unwrap());
        assert_eq!(hw.nvidia_runtime_status().unwrap(), "active");
        let feats = hw.control_features();
        assert_eq!(feats.len(), 5);
    }

    #[test]
    fn driver_ausente() {
        let f = FakeRoot::new();
        let hw = f.hw();
        assert!(!hw.driver_present());
        assert!(!hw.driver_note().is_empty());
        assert!(hw.driver_version().is_err());
        assert!(hw.fan_speed_pct().is_err());
        assert!(hw.control_features().is_empty());
        assert!(hw.cpu_temp_mc().is_err());
    }

    #[test]
    fn hwmon_acer_nao_e_encontrado() {
        let f = FakeRoot::new();
        f.write("sys/class/hwmon/hwmon0/name", "coretemp\n");
        let hw = f.hw();
        assert!(hw.cpu_temp_mc().is_err());
    }

    #[test]
    fn valor_zero_e_absurdo() {
        let f = root_completo();
        f.write("sys/class/hwmon/hwmon4/temp1_input", "0\n");
        f.write("sys/class/hwmon/hwmon4/fan1_input", "abc\n");
        let hw = f.hw();
        assert_eq!(hw.cpu_temp_mc().unwrap(), 0);
        assert!(hw.cpu_fan_rpm().is_err());
    }

    #[test]
    fn gpu_suspensa_le_status() {
        let f = root_completo();
        f.write(NVIDIA_PCI_REL, "suspended\n");
        f.write("sys/class/hwmon/hwmon4/temp2_input", "");
        let hw = f.hw();
        assert_eq!(hw.nvidia_runtime_status().unwrap(), "suspended");
        assert!(hw.gpu_temp_mc().is_err());
    }

    #[test]
    fn fan_speed_formatos() {
        let f = root_completo();
        let hw = f.hw();
        f.write(&format!("{NITRO_SENSE_REL}/fan_speed"), "100,10\n");
        assert_eq!(hw.fan_speed_pct().unwrap(), (100, 10));
        f.write(&format!("{NITRO_SENSE_REL}/fan_speed"), "100,100\n");
        assert_eq!(hw.fan_speed_pct().unwrap(), (100, 100));
        f.write(&format!("{NITRO_SENSE_REL}/fan_speed"), "lixo\n");
        assert!(hw.fan_speed_pct().is_err());
    }

    /// Item 15: mutex envenenado não derruba o serviço — a leitura
    /// cacheada recupera o guard e segue funcionando.
    #[test]
    fn item15_mutex_envenenado_recupera() {
        let f = root_completo();
        let hw = f.hw();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = lock(&hw.read_cache);
            panic!("envenena o cache");
        }));
        assert!(hw.read_cache.is_poisoned());
        assert_eq!(
            hw.fan_speed_pct_cached(Duration::from_secs(1)).unwrap(),
            (0, 0)
        );
    }

    #[test]
    fn hwmon_numero_muda() {
        // O número da pasta hwmon muda entre boots: funciona com outro número.
        let f = FakeRoot::new();
        f.write(&format!("{NITRO_SENSE_REL}/version"), "25.701\n");
        f.write("sys/class/hwmon/hwmon9/name", "acer\n");
        f.write("sys/class/hwmon/hwmon9/temp1_input", "43000\n");
        let hw = f.hw();
        assert_eq!(hw.cpu_temp_mc().unwrap(), 43_000);
    }
}
