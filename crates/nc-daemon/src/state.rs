//! Leitura tolerante do `state.toml` do serviço.
//! Arquivo ausente ou corrompido nunca derruba o serviço: usa o padrão,
//! guarda cópia `.bad` e avisa. Nada é gravado na M1.

use std::fs;
use std::path::Path;

use nc_core::{ServiceState, StateParse, parse_state};

/// Lê `dir/state.toml`. Devolve o estado e uma nota de log, se houver.
pub fn load_state(dir: &Path) -> (ServiceState, Option<String>) {
    let path = dir.join("state.toml");
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (ServiceState::default(), None);
        }
        Err(e) => {
            return (
                ServiceState::default(),
                Some(format!("{}: {e}; usando padrão", path.display())),
            );
        }
    };
    match parse_state(&content) {
        StateParse::Ok(s) => {
            let (s, avisos) = sanitize(*s);
            (s, (!avisos.is_empty()).then(|| avisos.join("; ")))
        }
        StateParse::UnsupportedVersion(v) => {
            let bad = path.with_extension("toml.bad");
            let _ = fs::copy(&path, &bad);
            (
                ServiceState::default(),
                Some(format!(
                    "state.toml versão {v} não suportada; cópia em {} e usando padrão",
                    bad.display()
                )),
            )
        }
        StateParse::Corrupt => {
            let bad = path.with_extension("toml.bad");
            let _ = fs::copy(&path, &bad);
            (
                ServiceState::default(),
                Some(format!(
                    "state.toml corrompido; cópia em {} e usando padrão",
                    bad.display()
                )),
            )
        }
    }
}

/// Valida o que veio do disco (item 8): preset salvo inválido é
/// descartado com aviso; ajuste ativo inválido vira Automático — um
/// `state.toml` editado à mão não pode gravar `1,5` no hardware.
fn sanitize(mut st: ServiceState) -> (ServiceState, Vec<String>) {
    let mut avisos = Vec::new();
    st.custom_presets.retain(|p| match p.pair.validate() {
        Ok(()) => true,
        Err(e) => {
            avisos.push(format!("preset {} descartado: {e}", p.name));
            false
        }
    });
    // O ajuste ativo "Personalizado" só vale com um fan_pair válido.
    if st.active_preset.as_deref() == Some(nc_core::fans::PRESET_CUSTOM) {
        let ok = st.fan_pair.as_ref().is_some_and(|p| p.validate().is_ok());
        if !ok {
            avisos.push("ajuste ativo inválido: voltando ao Automático".into());
            st.active_preset = None;
            st.fan_pair = None;
        }
    }
    // Preset ativo que não existe mais (apagado por invalidade ou à
    // mão): volta ao Automático.
    if let Some(id) = &st.active_preset
        && *id != nc_core::fans::PRESET_CUSTOM
        && !nc_core::fans::builtin_presets().iter().any(|p| p.id == *id)
        && !st.custom_presets.iter().any(|p| p.id == *id)
    {
        avisos.push(format!("preset ativo {id} não existe: Automático"));
        st.active_preset = None;
        st.fan_pair = None;
    }
    (st, avisos)
}

/// Grava `dir/state.toml` em arquivo temporário e renomeia — nunca
/// fica arquivo pela metade se o serviço morrer no meio.
pub fn save_state(dir: &Path, st: &ServiceState) -> Result<(), String> {
    let _ = fs::create_dir_all(dir);
    let content = nc_core::state_to_toml(st).map_err(|e| format!("serializa state: {e}"))?;
    let tmp = dir.join("state.toml.tmp");
    let path = dir.join("state.toml");
    fs::write(&tmp, content).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TmpDir {
        dir: std::path::PathBuf,
    }

    impl TmpDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "nc-state-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            fs::create_dir_all(&dir).expect("cria pasta");
            Self { dir }
        }
    }

    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn arquivo_ausente_da_padrao_sem_nota() {
        let t = TmpDir::new();
        let (st, note) = load_state(&t.dir);
        assert_eq!(st, ServiceState::default());
        assert!(note.is_none());
    }

    #[test]
    fn arquivo_ok_carrega() {
        let t = TmpDir::new();
        fs::write(
            t.dir.join("state.toml"),
            "version = 1\nactive_preset = \"equilibrado\"\n",
        )
        .expect("escreve");
        let (st, note) = load_state(&t.dir);
        assert_eq!(st.active_preset.as_deref(), Some("equilibrado"));
        assert!(note.is_none());
    }

    #[test]
    fn corrompido_usa_padrao_e_guarda_bad() {
        let t = TmpDir::new();
        fs::write(t.dir.join("state.toml"), "{{{{ não é toml").expect("escreve");
        let (st, note) = load_state(&t.dir);
        assert_eq!(st, ServiceState::default());
        assert!(note.is_some());
        assert!(t.dir.join("state.toml.bad").exists());
    }

    /// Item 8: state.toml com valores fora da faixa é sanitizado —
    /// curva de 1% e fixo de 5% não chegam ao hardware.
    #[test]
    fn item08_state_invalido_e_descartado() {
        let t = TmpDir::new();
        fs::write(
            t.dir.join("state.toml"),
            r#"version = 1
active_preset = "personalizado"

[fan_pair.cpu]
mode = "curve"
curve = [1, 1, 1, 1, 1, 1]
fixed_pct = 0

[fan_pair.gpu]
mode = "fixed"
curve = []
fixed_pct = 5

[[custom_presets]]
id = "custom:ruim"
name = "Ruim"
builtin = false

[custom_presets.pair.cpu]
mode = "fixed"
curve = []
fixed_pct = 5

[custom_presets.pair.gpu]
mode = "auto"
curve = []
fixed_pct = 0

[options]
"#,
        )
        .expect("escreve");
        let (st, note) = load_state(&t.dir);
        // Ajuste ativo inválido → Automático; preset salvo inválido
        // → descartado, com aviso.
        assert_eq!(st.active_preset, None);
        assert!(st.custom_presets.is_empty());
        // O aviso prova que foi a validação, e não um TOML corrompido.
        let note = note.expect("aviso");
        assert!(note.contains("ajuste ativo inválido"), "{note}");
        assert!(note.contains("Ruim descartado"), "{note}");
    }

    #[test]
    fn versao_nova_usa_padrao_e_guarda_bad() {
        let t = TmpDir::new();
        fs::write(t.dir.join("state.toml"), "version = 99\n").expect("escreve");
        let (st, note) = load_state(&t.dir);
        assert_eq!(st, ServiceState::default());
        assert!(note.is_some());
        assert!(t.dir.join("state.toml.bad").exists());
    }
}
