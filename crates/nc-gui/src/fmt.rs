//! Formatação em formato brasileiro: `2.712 RPM`, `7,4 GB`, `58 °C`.

/// `58 °C` a partir de milésimos de grau (arredonda).
pub fn temp(temp_mc: i64) -> String {
    format!("{} °C", (temp_mc as f64 / 1000.0).round() as i64)
}

/// `2.712` com ponto de milhar.
pub fn thousands(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// `7,4 GB` a partir de bytes, com 1 GB = 1024³. É a conta de RAM e
/// VRAM, em que "8 GB" e "6 GB" de fábrica são potências de dois.
pub fn gb(bytes: u64) -> String {
    gb_de(bytes as f64 / 1_073_741_824.0)
}

/// `493,4 GB` a partir de bytes, com 1 GB = 1.000.000.000. É a conta
/// de disco: a mesma do rótulo do SSD e do `df -H`.
pub fn gb_disco(bytes: u64) -> String {
    gb_de(bytes as f64 / 1e9)
}

fn gb_de(v: f64) -> String {
    let s = if v < 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.1}")
    };
    format!("{} GB", s.replace('.', ","))
}

/// `12,2 MB/s` a partir de bytes por segundo.
pub fn mb_s(bps: u64) -> String {
    let v = bps as f64 / 1_000_000.0;
    format!("{} MB/s", format!("{v:.1}").replace('.', ","))
}

/// `1,8 GHz` a partir de MHz.
pub fn ghz(mhz: u32) -> String {
    format!(
        "{} GHz",
        format!("{:.1}", mhz as f64 / 1000.0).replace('.', ",")
    )
}

/// `282 MHz`.
pub fn mhz(mhz: u32) -> String {
    format!("{mhz} MHz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_pt_br() {
        assert_eq!(temp(58_400), "58 °C");
        assert_eq!(temp(100_000), "100 °C");
    }

    #[test]
    fn milhar() {
        assert_eq!(thousands(2_712), "2.712");
        assert_eq!(thousands(8_167), "8.167");
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
    }

    #[test]
    fn gb_pt_br() {
        assert_eq!(gb(16 * 1_073_741_824), "16,0 GB");
        assert_eq!(gb(7 * 1_073_741_824 + 430_000_000), "7,4 GB");
        assert_eq!(gb(977_105_920), "0,91 GB");
        assert_eq!(gb_disco(493_408_342_016), "493,4 GB");
        assert_eq!(gb_disco(476_549_120), "0,48 GB");
    }
}
