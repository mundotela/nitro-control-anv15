//! Início automático da bandeja (M6), lado da sessão:
//! "Mostrar na bandeja" desligada grava uma cópia do `.desktop`
//! instalado com `Hidden=true` em `~/.config/autostart/` — e a bandeja
//! em execução se encerra sozinha ao ver a opção. Ligada, apaga a
//! cópia **se ela for nossa** (a marca do nc-core) e inicia a bandeja.
//! Um arquivo estranho no mesmo lugar nunca é tocado.
//!
//! As pastas saem das variáveis `NC_GUI_AUTOSTART_*` nos testes —
//! em produção são `/etc/xdg/autostart` e `~/.config/autostart`.

use std::path::PathBuf;

/// Fonte instalada (a que o `Hidden=true` copia).
fn fonte() -> PathBuf {
    std::env::var_os("NC_GUI_AUTOSTART_SRC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/xdg/autostart").join(nc_core::AGENT_AUTOSTART_FILE))
}

/// O `~/.config/autostart` do usuário.
fn pasta() -> PathBuf {
    std::env::var_os("NC_GUI_AUTOSTART_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let cfg = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let home = std::env::var_os("HOME").unwrap_or_default();
                    PathBuf::from(home).join(".config")
                });
            cfg.join("autostart")
        })
}

/// Binário da bandeja (`NC_GUI_AGENT_BIN` nos testes).
fn agent_bin() -> String {
    std::env::var("NC_GUI_AGENT_BIN").unwrap_or_else(|_| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("nitro-control-agent")))
            .filter(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "nitro-control-agent".into())
    })
}

/// Aplica a escolha confirmada pelo serviço. `ligado = false` grava a
/// cópia com `Hidden=true` (a bandeja em execução se encerra sozinha
/// ao ver a opção); `true` apaga a cópia se for nossa e sobe a bandeja.
pub fn aplicar(ligado: bool) {
    let copia = pasta().join(nc_core::AGENT_AUTOSTART_FILE);
    if ligado {
        match std::fs::read_to_string(&copia) {
            Ok(c) if nc_core::autostart_eh_nossa(&c) => {
                let _ = std::fs::remove_file(&copia);
            }
            _ => {}
        }
        subir();
    } else if !nc_core::autostart_pode_gravar(&std::fs::read_to_string(&copia)) {
        eprintln!(
            "nitro-control: {} não é nosso; deixei como está",
            copia.display()
        );
    } else if let Ok(orig) = std::fs::read_to_string(fonte()) {
        let _ = std::fs::create_dir_all(pasta());
        let _ = std::fs::write(&copia, nc_core::autostart_hidden_copy(&orig));
    }
}

/// Primeira leitura das opções ao abrir a janela: não houve escolha
/// nova, então nenhum arquivo é tocado. Com a opção ligada, só garante
/// que a bandeja está de pé — se já estiver, a segunda sai sozinha.
/// Sem isto, logo depois de instalar o ícone só viria no próximo login.
pub fn ao_abrir(ligado: bool) {
    if ligado {
        subir();
    }
}

/// Sobe a bandeja como processo independente da janela: `setsid -f`
/// sai na hora e o wait curto recolhe — sem zumbi, e a bandeja
/// sobrevive à janela fechar.
fn subir() {
    let bin = agent_bin();
    match std::process::Command::new("setsid")
        .args(["-f", &bin])
        .spawn()
    {
        Ok(mut filho) => {
            std::thread::spawn(move || {
                let _ = filho.wait();
            });
        }
        Err(e) => eprintln!("nitro-control: bandeja não subiu: {e}"),
    }
}
