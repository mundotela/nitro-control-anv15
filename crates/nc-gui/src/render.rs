//! Qual placa desenha a janela.
//!
//! O eframe pede a placa mais forte, e só listar as placas já abre
//! `/dev/nvidia*` e mantém aberto até fechar a janela — em qualquer
//! tela, o que pode impedir a NVIDIA de dormir. Aqui a janela é
//! desenhada pela Intel: quem carrega os drivers de vídeo é o Vulkan e
//! o EGL, e eles só aceitam essa escolha por variável de ambiente,
//! lida no início. Por isso o programa se reinicia uma vez, no mesmo
//! processo, já com elas.

use std::os::unix::process::CommandExt;
use std::path::Path;

/// Marca de "já reiniciou". Definida por fora, desliga a escolha:
/// `NC_GUI_RENDER=livre nitro-control`.
const MARCA: &str = "NC_GUI_RENDER";
const MESA_EGL: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";

/// Variáveis a definir. Vazio = seguir como está: já reiniciou, não há
/// Intel para desenhar, ou não há NVIDIA para evitar.
fn variaveis(ja: bool, fabricantes: &[String], mesa: bool) -> Vec<(&'static str, &'static str)> {
    let tem = |v: &str| fabricantes.iter().any(|f| f == v);
    if ja || !tem("0x8086") || !tem("0x10de") {
        return Vec::new();
    }
    let mut v = vec![
        (MARCA, "intel"),
        ("VK_LOADER_DRIVERS_DISABLE", "*nvidia*"),
        ("WGPU_POWER_PREF", "low"),
    ];
    if mesa {
        v.push(("__EGL_VENDOR_LIBRARY_FILENAMES", MESA_EGL));
    }
    v
}

/// Fabricante de cada placa com saída de desenho. É arquivo do
/// kernel sobre o dispositivo PCI: ler não acorda a placa.
fn fabricantes(drm: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(drm) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .filter_map(|e| std::fs::read_to_string(e.path().join("device/vendor")).ok())
        .map(|s| s.trim().to_string())
        .collect()
}

/// Chamar antes de qualquer outra coisa no `main`. Se algo falhar, a
/// janela abre mesmo assim, com a placa que o sistema escolher.
pub fn preferir_intel() {
    let vars = variaveis(
        std::env::var_os(MARCA).is_some(),
        &fabricantes(Path::new("/sys/class/drm")),
        Path::new(MESA_EGL).exists(),
    );
    if vars.is_empty() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let erro = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .envs(vars)
        .exec();
    eprintln!("nitro-control: não reiniciou para desenhar pela Intel: {erro}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_troca_com_intel_e_nvidia_e_uma_vez() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let duas = v(&["0x8086", "0x10de"]);
        assert_eq!(variaveis(false, &duas, true).len(), 4);
        assert_eq!(variaveis(false, &duas, false).len(), 3);
        assert!(variaveis(true, &duas, true).is_empty());
        assert!(variaveis(false, &v(&["0x10de"]), true).is_empty());
        assert!(variaveis(false, &v(&["0x8086"]), true).is_empty());
        assert!(variaveis(false, &[], true).is_empty());
    }
}
