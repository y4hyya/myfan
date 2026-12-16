//! Number formatting shared by the CLI and the TUI.

pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// "2,320", or "—" when the value is not a number.
pub fn rpm(value: f32) -> String {
    if value.is_finite() { thousands(value.max(0.0).round() as u64) } else { "—".into() }
}

/// "74 °C", or "—" when there is no reading.
pub fn celsius(value: Option<f32>) -> String {
    match value {
        Some(v) if v.is_finite() => format!("{} °C", v.round() as i32),
        _ => "—".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_groups_digits() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(2320), "2,320");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn rpm_rounds_and_handles_garbage() {
        assert_eq!(rpm(2319.6), "2,320");
        assert_eq!(rpm(f32::NAN), "—");
        assert_eq!(rpm(-5.0), "0");
    }

    #[test]
    fn celsius_formats_or_dashes() {
        assert_eq!(celsius(Some(74.4)), "74 °C");
        assert_eq!(celsius(None), "—");
    }
}
