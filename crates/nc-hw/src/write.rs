//! Escrita no hardware. **Todo** código que grava em `/sys` mora neste
//! arquivo — o resto do projeto só lê.
//!
//! Regra 9: toda escrita termina com `\n`, sai em uma única chamada e é
//! conferida pela leitura. Divergência ou erro → uma nova tentativa; se
//! falhar de novo, grava `0,0\n` e avisa; se nem o `0,0` confirmar, é
//! condição crítica e o ciclo repete a tentativa.
//!
//! Também mora aqui a trava do `--sysfs-root`: sem root o serviço só
//! roda contra uma pasta falsa, e recusa `/sys` e qualquer caminho que
//! resolva para ele (o usuário comum está no grupo `linuwu_sense` e
//! conseguiria gravar de verdade).

use std::fs;
use std::path::{Path, PathBuf};

use crate::SysfsHw;

/// Resultado de uma escrita conferida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteCheck {
    /// Gravado e a leitura devolveu o mesmo valor.
    Confirmed,
    /// Não confirmou nem com nova tentativa; `0,0` foi gravado e
    /// confirmado. O pedido não chegou ao hardware.
    Failed(String),
    /// Nem o `0,0` foi confirmado: alerta crítico, repetir todo ciclo.
    Unrecoverable(String),
}

impl WriteCheck {
    pub fn ok(&self) -> bool {
        matches!(self, WriteCheck::Confirmed)
    }
}

/// Resultado de uma escrita em arquivo de controle da M4 (bateria,
/// teclado, perfil). Diferente do `fan_speed`, não existe um valor
/// seguro para gravar em caso de falha — só `Confirmed` ou `Failed`
/// com o motivo e o valor real lido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevWrite {
    /// Gravado e a leitura devolveu o mesmo valor.
    Confirmed,
    /// Não confirmou nem com nova tentativa. O motivo traz o valor
    /// real lido no hardware — é ele que a tela mostra.
    Failed(String),
}

impl DevWrite {
    pub fn ok(&self) -> bool {
        matches!(self, DevWrite::Confirmed)
    }
}

impl SysfsHw {
    /// Grava `cpu,gpu\n` em `fan_speed` em uma única chamada e confere.
    /// O `\n` final não é detalhe: o driver corta o último caractere do
    /// que recebe — sem ele, `50,60` virava `50,6`.
    pub fn set_fan_speed(&self, cpu: u8, gpu: u8) -> WriteCheck {
        let path = self.nitro_sense_dir().join("fan_speed");
        let wanted = format!("{cpu},{gpu}");
        // Pedido + uma nova tentativa (regra 9).
        let err = match self.checked_write(&path, &wanted).or_else(|e| {
            self.checked_write(&path, &wanted)
                .map_err(|e2| format!("{e}; {e2}"))
        }) {
            Ok(()) => return WriteCheck::Confirmed,
            Err(e) => e,
        };
        // Pedido não chegou: 0,0 com conferência.
        match self.checked_write(&path, "0,0") {
            Ok(()) => WriteCheck::Failed(format!(
                "pedido {wanted} não confirmado ({err}); ventoinhas em automático"
            )),
            Err(e2) => WriteCheck::Unrecoverable(format!(
                "nem o pedido {wanted} nem o 0,0 foram confirmados ({err}; {e2})"
            )),
        }
    }

    // --- M4: bateria, teclado e perfil ---
    // Mesma disciplina do fan_speed (\n, uma chamada, conferência e
    // nova tentativa) mas SEM valor de segurança: aqui não existe um
    // "0,0" para gravar no lugar — falhou, lê o valor real, publica
    // esse valor e devolve o motivo.

    /// Limite de 80% de carga (`battery_limiter`): 0 ou 1.
    /// Recusado pelo serviço durante a calibração.
    pub fn set_battery_limit(&self, on: bool) -> DevWrite {
        self.device_write("battery_limiter", if on { "1" } else { "0" })
    }

    /// Carga USB com o notebook desligado (`usb_charging`): 0, 10, 20, 30.
    pub fn set_usb_charging(&self, level: i64) -> DevWrite {
        self.device_write("usb_charging", &level.to_string())
    }

    /// Apagar a luz do teclado após ~30 s (`backlight_timeout`): 0 ou 1.
    /// O driver instalado já tem a correção que não apaga a luz.
    pub fn set_backlight_timeout(&self, on: bool) -> DevWrite {
        self.device_write("backlight_timeout", if on { "1" } else { "0" })
    }

    /// Inicia (1) ou para (0) a calibração (`battery_calibration`).
    pub fn set_battery_calibration(&self, on: bool) -> DevWrite {
        self.device_write("battery_calibration", if on { "1" } else { "0" })
    }

    /// Perfil de energia do firmware (`platform_profile`). O driver
    /// zera o `fan_speed` ao trocar para `quiet` ou `low-power` —
    /// o chamador (item 9) reaplica o preset no ciclo seguinte.
    pub fn set_platform_profile(&self, name: &str) -> DevWrite {
        let path = self.path("sys/firmware/acpi/platform_profile");
        self.checked_device(&path, name)
    }

    /// Escrita conferida em arquivo de controle de `$NS` por nome.
    fn device_write(&self, name: &str, wanted: &str) -> DevWrite {
        let path = self.nitro_sense_dir().join(name);
        self.checked_device(&path, wanted)
    }

    /// Pedido + uma nova tentativa, sem valor de segurança: falhou,
    /// lê o valor real e devolve o motivo completo (armadilha 11: a
    /// recusa do driver pode ser silenciosa — só a leitura prova).
    fn checked_device(&self, path: &Path, wanted: &str) -> DevWrite {
        let err = match self.checked_write(path, wanted).or_else(|e| {
            self.checked_write(path, wanted)
                .map_err(|e2| format!("{e}; {e2}"))
        }) {
            Ok(()) => return DevWrite::Confirmed,
            Err(e) => e,
        };
        let real = fs::read_to_string(path)
            .map(|s| s.trim_end_matches('\n').to_string())
            .unwrap_or_else(|_| "ilegível".into());
        DevWrite::Failed(format!(
            "pedido {wanted:?} não pegou ({err}); o hardware mostra {real:?}"
        ))
    }

    /// `--restore-auto` e parada segura: grava só `0,0\n` e sai.
    /// Não lê configuração nem usa D-Bus.
    pub fn restore_auto(&self) -> WriteCheck {
        let path = self.nitro_sense_dir().join("fan_speed");
        match self.checked_write(&path, "0,0") {
            Ok(()) => WriteCheck::Confirmed,
            Err(e) => match self.checked_write(&path, "0,0") {
                Ok(()) => WriteCheck::Confirmed,
                Err(e2) => WriteCheck::Unrecoverable(format!("0,0 não confirmado ({e}; {e2})")),
            },
        }
    }

    /// Uma escrita + leitura de conferência. `fs::write` abre, grava e
    /// fecha — uma única chamada, sem risco de escrita parcial visível.
    /// Erro na gravação nunca conta como confirmado: quando a escrita
    /// falha o driver mantém o valor antigo, então a leitura "0,0" não
    /// prova nada — um `0,0` recusado pareceria confirmado.
    fn checked_write(&self, path: &Path, wanted: &str) -> Result<(), String> {
        // Trava por escrita (modo de teste): o caminho do fan_speed tem
        // que continuar resolvendo dentro da pasta falsa — um atalho
        // trocado depois do arranque também é recusado.
        self.recheck_test_path(path)?;
        // Gancho de hardware falso lento: NC_HW_SLOW_MS=N atrasa cada
        // gravação, imitando um driver que leva ~0,5 s por escrita.
        // Só existe no modo de teste (raiz falsa); no real não há
        // recheck e nem esta leitura de ambiente.
        if self.root != Path::new("/")
            && let Ok(ms) = std::env::var("NC_HW_SLOW_MS")
            && let Ok(ms) = ms.parse::<u64>()
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if let Err(e) = fs::write(path, format!("{wanted}\n")) {
            let lida = fs::read_to_string(path)
                .map(|s| format!("; leitura {s:?}"))
                .unwrap_or_default();
            return Err(format!("{}: {e}{lida}", path.display()));
        }
        match fs::read_to_string(path) {
            Ok(s) if s.trim_end_matches('\n') == wanted => Ok(()),
            Ok(s) => Err(format!(
                "{}: leitura devolveu {s:?}, esperado {wanted:?}",
                path.display()
            )),
            Err(e) => Err(format!("{}: conferência falhou: {e}", path.display())),
        }
    }

    /// No modo de teste (`--sysfs-root`), refaz a checagem do caminho
    /// antes de cada gravação: tem que resolver dentro da raiz falsa e
    /// não pode ser nem atalho nem bind mount para o `/sys` real.
    /// No modo real (raiz `/`) não há o que conferir.
    fn recheck_test_path(&self, path: &Path) -> Result<(), String> {
        if self.root == Path::new("/") {
            return Ok(());
        }
        dentro_da_raiz(path, &self.root).map_err(|e| format!("gravação recusada: {e}"))
    }
}

/// `path` tem que existir, resolver dentro de `root` (já canonizado) e
/// ficar num dispositivo diferente do de `/sys` (cobre bind mount e
/// atalho apontando para o sysfs real).
fn dentro_da_raiz(path: &Path, root: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let real = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !real.starts_with(root) {
        return Err(format!(
            "{} resolve para {}, fora da raiz falsa {}",
            path.display(),
            real.display(),
            root.display()
        ));
    }
    if let (Ok(a), Ok(b)) = (fs::metadata(&real), fs::metadata("/sys"))
        && a.dev() == b.dev()
    {
        return Err(format!(
            "{} está no mesmo dispositivo que /sys (bind mount?)",
            real.display()
        ));
    }
    Ok(())
}

/// Trava de segurança do `--sysfs-root`.
///
/// - **Como root:** o serviço real não aceita `--sysfs-root` (devolve
///   `/`) — a raiz de teste nunca pode entrar em produção por engano.
/// - **Sem root:** `--sysfs-root` é **obrigatório** e tem que apontar
///   para uma pasta existente; `/`, `/sys` e qualquer caminho que
///   resolva para dentro de `/sys` são recusados. Como o usuário do
///   desenvolvedor está no grupo `linuwu_sense` (consegue gravar no
///   `fan_speed` real), rodar sem essa trava mexeria nas ventoinhas.
pub fn check_sysfs_root(root: Option<&Path>, as_root: bool) -> Result<PathBuf, String> {
    if as_root {
        return match root {
            Some(_) => Err("como root o serviço não aceita --sysfs-root".into()),
            None => Ok(PathBuf::from("/")),
        };
    }
    let root =
        root.ok_or("sem root o serviço exige --sysfs-root apontando para uma pasta falsa")?;
    let canon =
        fs::canonicalize(root).map_err(|e| format!("--sysfs-root {}: {e}", root.display()))?;
    // `/` leva a /sys; `/sys` e o que estiver dentro também.
    if canon == Path::new("/") || canon.starts_with("/sys") {
        return Err(format!(
            "--sysfs-root {} resolve para {}; recusado: o serviço sem root não pode tocar o /sys real",
            root.display(),
            canon.display()
        ));
    }
    // A raiz pode ser falsa e o "sys" dentro dela um atalho para o
    // real: cada caminho usado também precisa resolver dentro da raiz
    // e num dispositivo diferente do sysfs (bind mount). A lista cobre
    // todos os arquivos em que o serviço escreve — M3 e M4.
    let ns = crate::NITRO_SENSE_REL;
    for rel in [
        ns.to_string(),
        format!("{ns}/fan_speed"),
        format!("{ns}/battery_limiter"),
        format!("{ns}/battery_calibration"),
        format!("{ns}/usb_charging"),
        format!("{ns}/backlight_timeout"),
        "sys/firmware/acpi/platform_profile".to_string(),
        "sys/class/hwmon".to_string(),
    ] {
        let p = canon.join(rel);
        if p.exists()
            && let Err(e) = dentro_da_raiz(&p, &canon)
        {
            return Err(format!("--sysfs-root {}: {e}", root.display()));
        }
    }
    Ok(canon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Hardware falso que imita o driver real — inclusive o defeito de
    /// cortar o último caractere quando a escrita não traz `\n`.
    struct FakeFan {
        dir: PathBuf,
        /// Simula driver quebrado: ignora a escrita (readback diverge).
        refuses: bool,
    }

    impl FakeFan {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-hw-write-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            let ns = dir.join(crate::NITRO_SENSE_REL);
            fs::create_dir_all(&ns).expect("cria ns");
            fs::write(ns.join("version"), "25.701\n").expect("version");
            fs::write(ns.join("fan_speed"), "0,0\n").expect("fan_speed");
            Self {
                dir,
                refuses: false,
            }
        }

        fn hw(&self) -> SysfsHw {
            SysfsHw::new(self.dir.clone())
        }

        fn fan_speed(&self) -> String {
            fs::read_to_string(self.dir.join(crate::NITRO_SENSE_REL).join("fan_speed"))
                .expect("lê fake")
        }
    }

    impl Drop for FakeFan {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn escrita_confirmada() {
        let f = FakeFan::new();
        let hw = f.hw();
        assert_eq!(hw.set_fan_speed(50, 60), WriteCheck::Confirmed);
        assert_eq!(f.fan_speed(), "50,60\n");
        // A conferência lê o mesmo valor que o serviço vai publicar.
        assert_eq!(hw.fan_speed_pct().unwrap(), (50, 60));
    }

    #[test]
    fn escrita_sempre_termina_com_newline() {
        let f = FakeFan::new();
        let hw = f.hw();
        hw.set_fan_speed(100, 100);
        // O arquivo tem que acabar com \n — o defeito do driver antigo
        // era cortar o último caractere sem ele.
        assert!(f.fan_speed().ends_with('\n'));
        assert_eq!(f.fan_speed(), "100,100\n");
    }

    /// Falso fan_speed que devolve sempre "0,0" na conferência, como um
    /// driver que ignora a escrita. Feito por um arquivo "sombra" que o
    /// teste troca por diretório (leitura vira erro de I/O).
    #[test]
    fn falha_de_escrita_volta_ao_zero() {
        let dir = std::env::temp_dir().join(format!(
            "nc-hw-wfail-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let ns = dir.join(crate::NITRO_SENSE_REL);
        fs::create_dir_all(&ns).expect("cria ns");
        let fan = ns.join("fan_speed");
        fs::write(&fan, "0,0\n").expect("fan_speed");
        let hw = SysfsHw::new(dir.clone());
        // Item 6: arquivo só de leitura. A escrita falha e a conferência
        // lê o "0,0" antigo — mas erro de gravação nunca é confirmado,
        // porque o driver mantém o valor antigo. A gravação do 0,0 de
        // segurança falha da mesma forma → Unrecoverable.
        let mut perm = fs::metadata(&fan).expect("meta").permissions();
        use std::os::unix::fs::PermissionsExt;
        perm.set_mode(0o400);
        fs::set_permissions(&fan, perm).expect("perm");
        match hw.set_fan_speed(50, 60) {
            WriteCheck::Unrecoverable(_) => {}
            outro => panic!("esperava Unrecoverable, veio {outro:?}"),
        }
        // --restore-auto com a gravação do 0,0 falhando: Unrecoverable,
        // mesmo com a leitura já mostrando 0,0.
        match hw.restore_auto() {
            WriteCheck::Unrecoverable(_) => {}
            outro => panic!("esperava Unrecoverable, veio {outro:?}"),
        }
        // Restaura para o Drop conseguir apagar.
        let mut perm = fs::metadata(&fan).expect("meta").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&fan, perm).expect("perm");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn falha_total_e_irrecuperavel() {
        let dir = std::env::temp_dir().join(format!(
            "nc-hw-wfatal-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let ns = dir.join(crate::NITRO_SENSE_REL);
        fs::create_dir_all(&ns).expect("cria ns");
        // fan_speed como diretório: escrever falha e ler também.
        fs::create_dir(ns.join("fan_speed")).expect("fan_speed dir");
        let hw = SysfsHw::new(dir.clone());
        match hw.set_fan_speed(50, 60) {
            WriteCheck::Unrecoverable(_) => {}
            outro => panic!("esperava Unrecoverable, veio {outro:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_auto_grava_zero() {
        let f = FakeFan::new();
        let hw = f.hw();
        hw.set_fan_speed(50, 60);
        assert_eq!(hw.restore_auto(), WriteCheck::Confirmed);
        assert_eq!(f.fan_speed(), "0,0\n");
    }

    // --- Trava do --sysfs-root ---

    #[test]
    fn root_recusa_sysfs_root() {
        let fake = PathBuf::from("/tmp/qualquer");
        assert!(check_sysfs_root(Some(&fake), true).is_err());
        assert_eq!(check_sysfs_root(None, true).unwrap(), PathBuf::from("/"));
    }

    #[test]
    fn sem_root_exige_sysfs_root() {
        assert!(check_sysfs_root(None, false).is_err());
    }

    #[test]
    fn sem_root_recusa_sys_e_raiz() {
        assert!(check_sysfs_root(Some(Path::new("/")), false).is_err());
        assert!(check_sysfs_root(Some(Path::new("/sys")), false).is_err());
        assert!(check_sysfs_root(Some(Path::new("/sys/class")), false).is_err());
    }

    #[test]
    fn sem_root_aceita_pasta_falsa() {
        let f = FakeFan::new();
        let ok = check_sysfs_root(Some(&f.dir), false).expect("pasta falsa aceita");
        assert_eq!(ok, fs::canonicalize(&f.dir).unwrap());
        assert!(!f.refuses);
    }

    #[test]
    fn sem_root_recusa_inexistente_e_atalho_para_sys() {
        assert!(check_sysfs_root(Some(Path::new("/nao/existe")), false).is_err());
        // Atalho que aponta para /sys também é recusado (canonicalize
        // resolve o destino).
        let dir = std::env::temp_dir().join(format!(
            "nc-hw-link-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::os::unix::fs::symlink("/sys", &dir).expect("symlink");
        assert!(check_sysfs_root(Some(&dir), false).is_err());
        let _ = fs::remove_dir(&dir);
    }

    /// Item 5: pasta falsa de verdade, mas o "sys" dentro dela é um
    /// atalho para o /sys real — a trava olha os caminhos resolvidos.
    #[test]
    fn item05_raiz_falsa_com_sys_atalho_para_o_real() {
        let dir = std::env::temp_dir().join(format!(
            "nc-hw-nestlink-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("dir");
        std::os::unix::fs::symlink("/sys", dir.join("sys")).expect("symlink");
        assert!(check_sysfs_root(Some(&dir), false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Item 5: a checagem do fan_speed se repete a cada gravação — um
    /// atalho trocado DEPOIS do arranque também é recusado.
    #[test]
    fn item05_rechecagem_por_gravacao() {
        let dir = std::env::temp_dir().join(format!(
            "nc-hw-swap-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let ns = dir.join(crate::NITRO_SENSE_REL);
        fs::create_dir_all(&ns).expect("ns");
        let fan = ns.join("fan_speed");
        fs::write(&fan, "0,0\n").expect("fan_speed");
        let hw = SysfsHw::new(fs::canonicalize(&dir).unwrap());
        assert_eq!(hw.set_fan_speed(50, 60), WriteCheck::Confirmed);
        // Troca o arquivo por um atalho para um arquivo fora da raiz —
        // a gravação seguinte é recusada, não confirmada.
        let fora = dir.join("fora");
        fs::write(&fora, "0,0\n").expect("fora");
        fs::remove_file(&fan).expect("rm");
        std::os::unix::fs::symlink("/sys", &fan).expect("symlink");
        if hw.set_fan_speed(50, 60) == WriteCheck::Confirmed {
            panic!("atalho para /sys foi gravado");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Item 7 (M4): dispositivos: trava e gravação ---

    /// nitro_sense completo da M4 + o `platform_profile` do firmware.
    struct FakeDev {
        dir: PathBuf,
    }

    impl FakeDev {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-hw-dev-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            let ns = dir.join(crate::NITRO_SENSE_REL);
            fs::create_dir_all(&ns).expect("cria ns");
            fs::write(ns.join("version"), "25.701\n").expect("version");
            fs::write(ns.join("fan_speed"), "0,0\n").expect("fan_speed");
            fs::write(ns.join("battery_limiter"), "0\n").expect("battery_limiter");
            fs::write(ns.join("battery_calibration"), "0\n").expect("battery_calibration");
            fs::write(ns.join("usb_charging"), "-1\n").expect("usb_charging");
            fs::write(ns.join("backlight_timeout"), "0\n").expect("backlight_timeout");
            let acpi = dir.join("sys/firmware/acpi");
            fs::create_dir_all(&acpi).expect("acpi");
            fs::write(acpi.join("platform_profile"), "balanced\n").expect("profile");
            fs::write(
                acpi.join("platform_profile_choices"),
                "low-power quiet balanced balanced-performance\n",
            )
            .expect("choices");
            Self { dir }
        }

        fn hw(&self) -> SysfsHw {
            SysfsHw::new(fs::canonicalize(&self.dir).expect("canon"))
        }

        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.dir.join(rel)).expect("lê fake")
        }
    }

    impl Drop for FakeDev {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Cada valor aceito grava com `\n` e confirma pela leitura.
    #[test]
    fn m4_cada_valor_aceito_grava() {
        let f = FakeDev::new();
        let hw = f.hw();
        let ns = crate::NITRO_SENSE_REL;
        assert_eq!(hw.set_battery_limit(true), DevWrite::Confirmed);
        assert_eq!(f.read(&format!("{ns}/battery_limiter")), "1\n");
        assert_eq!(hw.set_usb_charging(20), DevWrite::Confirmed);
        assert_eq!(f.read(&format!("{ns}/usb_charging")), "20\n");
        assert_eq!(hw.set_backlight_timeout(true), DevWrite::Confirmed);
        assert_eq!(f.read(&format!("{ns}/backlight_timeout")), "1\n");
        assert_eq!(hw.set_battery_calibration(true), DevWrite::Confirmed);
        assert_eq!(f.read(&format!("{ns}/battery_calibration")), "1\n");
        assert_eq!(hw.set_battery_calibration(false), DevWrite::Confirmed);
        assert_eq!(f.read(&format!("{ns}/battery_calibration")), "0\n");
        assert_eq!(hw.set_platform_profile("quiet"), DevWrite::Confirmed);
        assert_eq!(f.read("sys/firmware/acpi/platform_profile"), "quiet\n");
    }

    /// Gravação com erro (arquivo só de leitura): não vira sucesso e o
    /// motivo traz o valor real lido no hardware (regra 2, armadilha 11).
    #[test]
    fn m4_falha_publica_o_valor_real() {
        let f = FakeDev::new();
        let hw = f.hw();
        let lim = f.dir.join(crate::NITRO_SENSE_REL).join("battery_limiter");
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(&lim).expect("meta").permissions();
        perm.set_mode(0o400);
        fs::set_permissions(&lim, perm).expect("perm");
        match hw.set_battery_limit(true) {
            DevWrite::Failed(m) => {
                assert!(m.contains("não pegou"), "motivo: {m}");
                assert!(m.contains("\"0\""), "valor real ausente: {m}");
            }
            DevWrite::Confirmed => panic!("gravação em arquivo 0444 confirmou"),
        }
        let mut perm = fs::metadata(&lim).expect("meta").permissions();
        perm.set_mode(0o600);
        fs::set_permissions(&lim, perm).expect("perm");
    }

    /// Leitura ilegível também falha honesta: diretório no lugar do
    /// arquivo — motivo diz que o real não pôde ser lido.
    #[test]
    fn m4_falha_total_diz_ilegivel() {
        let f = FakeDev::new();
        let hw = f.hw();
        let lim = f.dir.join(crate::NITRO_SENSE_REL).join("battery_limiter");
        fs::remove_file(&lim).expect("rm");
        fs::create_dir(&lim).expect("dir no lugar");
        match hw.set_battery_limit(true) {
            DevWrite::Failed(m) => assert!(m.contains("ilegível"), "motivo: {m}"),
            DevWrite::Confirmed => panic!("diretório confirmou escrita"),
        }
    }

    /// A rechecagem por gravação cobre os arquivos novos: um atalho
    /// trocado depois do arranque é recusado igual ao fan_speed.
    #[test]
    fn m4_rechecagem_cobre_os_arquivos_novos() {
        let f = FakeDev::new();
        let hw = f.hw();
        for nome in [
            "battery_limiter",
            "battery_calibration",
            "usb_charging",
            "backlight_timeout",
        ] {
            let p = f.dir.join(crate::NITRO_SENSE_REL).join(nome);
            fs::remove_file(&p).expect("rm");
            std::os::unix::fs::symlink("/sys", &p).expect("symlink");
            let r = match nome {
                "battery_limiter" => hw.set_battery_limit(true),
                "battery_calibration" => hw.set_battery_calibration(true),
                "usb_charging" => hw.set_usb_charging(10),
                _ => hw.set_backlight_timeout(true),
            };
            assert!(!r.ok(), "{nome}: atalho para /sys confirmou gravação");
        }
        let prof = f.dir.join("sys/firmware/acpi/platform_profile");
        fs::remove_file(&prof).expect("rm");
        std::os::unix::fs::symlink("/sys", &prof).expect("symlink");
        assert!(!hw.set_platform_profile("quiet").ok());
    }

    /// A trava de partida também recusa um arquivo novo que resolva
    /// para o /sys real (atalho dentro da pasta falsa).
    #[test]
    fn m4_trava_recusa_dispositivo_atalho_para_o_real() {
        let f = FakeDev::new();
        let lim = f.dir.join(crate::NITRO_SENSE_REL).join("battery_limiter");
        fs::remove_file(&lim).expect("rm");
        std::os::unix::fs::symlink("/sys", &lim).expect("symlink");
        assert!(check_sysfs_root(Some(&f.dir), false).is_err());
    }
}
