//! Montagem da telemetria do ciclo: leitura + sanidade + motivo.
//! Número sem leitura vira campo inválido e `note`, nunca valor inventado.

use std::time::Duration;

use nc_core::{GpuReading, SensorError, check_fan_rpm, check_temp_mc, classify_gpu_temp};
use nc_hw::{HwError, SysfsHw};

use crate::dbus::{Telemetry, VALID_CPU_FAN, VALID_CPU_TEMP, VALID_GPU_FAN, VALID_GPU_TEMP};

/// Frescor máximo das leituras que só servem para detectar mudança
/// externa (perfil, fonte, `fan_speed`). Cada uma passa por ACPI/WMI/EC
/// e custa tempo de kernel; 5 s de defasagem na detecção é aceitável.
const DETECT_TTL: Duration = Duration::from_secs(5);

fn to_sensor(r: Result<i64, HwError>) -> Result<i64, SensorError> {
    r.map_err(|_| SensorError::ReadError)
}

/// Lê todos os sensores uma vez e monta o sinal.
pub fn collect(hw: &SysfsHw) -> Telemetry {
    let mut mask = 0u32;
    let mut notes: Vec<String> = Vec::new();

    let cpu_temp_mc = match to_sensor(hw.cpu_temp_mc()).and_then(check_temp_mc) {
        Ok(t) => {
            mask |= VALID_CPU_TEMP;
            t
        }
        Err(e) => {
            notes.push(format!("cpu_temp: {}", note_of(e)));
            0
        }
    };

    let gpu_read = classify_gpu_temp(
        to_sensor(hw.gpu_temp_mc()),
        hw.nvidia_runtime_status().ok().as_deref(),
    );
    let gpu_temp_mc = match gpu_read {
        GpuReading::Value(t) => {
            mask |= VALID_GPU_TEMP;
            t
        }
        GpuReading::Suspended => {
            notes.push("gpu_temp: GPU em repouso".to_string());
            0
        }
        GpuReading::Invalid(m) => {
            notes.push(format!("gpu_temp: {m}"));
            0
        }
    };

    let cpu_fan_rpm = match to_sensor(hw.cpu_fan_rpm()).and_then(check_fan_rpm) {
        Ok(r) => {
            mask |= VALID_CPU_FAN;
            r
        }
        Err(e) => {
            notes.push(format!("cpu_fan: {}", note_of(e)));
            0
        }
    };

    let gpu_fan_rpm = match to_sensor(hw.gpu_fan_rpm()).and_then(check_fan_rpm) {
        Ok(r) => {
            mask |= VALID_GPU_FAN;
            r
        }
        Err(e) => {
            notes.push(format!("gpu_fan: {}", note_of(e)));
            0
        }
    };

    // Registro do último pedido, não medida real. Erro vira -1.
    let (req_cpu_pct, req_gpu_pct) = match hw.fan_speed_pct_cached(DETECT_TTL) {
        Ok((c, g)) => (i64::from(c), i64::from(g)),
        Err(_) => (-1, -1),
    };
    if !hw.driver_present() {
        notes.push(hw.driver_note());
    }

    Telemetry {
        cpu_temp_mc,
        gpu_temp_mc,
        cpu_fan_rpm,
        gpu_fan_rpm,
        req_cpu_pct,
        req_gpu_pct,
        valid_mask: mask,
        note: notes.join("; "),
        // Preenchidos pelo ciclo em main.rs depois da decisão do
        // controle (temperatura usada pela curva e situação).
        curve_cpu_mc: 0,
        curve_gpu_mc: 0,
        control: nc_core::ControlState::Normal,
    }
}

fn note_of(e: SensorError) -> &'static str {
    match e {
        SensorError::ReadError => "falha de leitura",
        SensorError::OutOfRange => "valor fora da faixa",
    }
}

/// Frase que muda quando algo de fora mexe no estado observado
/// (perfil, fonte de energia, presença do driver ou `fan_speed`).
/// Devolve `None` se nada mudou em relação ao ciclo anterior não;
/// devolve sempre `Some`: o chamador compara com a chave anterior.
pub fn state_change_key(hw: &SysfsHw, t: &Telemetry) -> Option<String> {
    Some(format!(
        "{} driver={} fan_speed={},{}",
        power_key(hw),
        hw.driver_present(),
        t.req_cpu_pct,
        t.req_gpu_pct
    ))
}

/// Perfil e fonte de energia: a mudança que pede regravar (regra 7).
pub fn power_key(hw: &SysfsHw) -> String {
    let profile = hw
        .platform_profile_cached(DETECT_TTL)
        .unwrap_or_else(|_| "?".to_string());
    // ACAD/online via ACPI custa ~21 ms de kernel: cache de 5 s.
    let src = match hw.ac_online_cached(DETECT_TTL) {
        Ok(true) => "ac",
        Ok(false) => "battery",
        Err(_) => "?",
    };
    format!("profile={profile} power={src}")
}
