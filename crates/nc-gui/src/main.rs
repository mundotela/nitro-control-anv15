#![forbid(unsafe_code)]

mod app;
mod autostart;
mod battery;
mod bus;
mod cpu;
mod fans;
mod fmt;
mod gpu;
mod keyboard;
mod layout;
mod local;
mod memdisk;
mod nvml;
mod overview;
mod render;
mod state;
mod system;
mod theme;
mod widgets;
mod windowctl;

fn main() -> eframe::Result<()> {
    render::preferir_intel();
    // Janela única por sessão (M6): já existe uma → pede foco a ela
    // e sai. A bandeja chama `Show`/`Close` no nome reivindicado.
    let win_rx = match windowctl::claim() {
        windowctl::Claim::Owner(rx) => Some(rx),
        windowctl::Claim::Taken => {
            windowctl::show_existente();
            std::process::exit(0);
        }
        windowctl::Claim::Unavailable => None,
    };
    app::run(win_rx)
}
