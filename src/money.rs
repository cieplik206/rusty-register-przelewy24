//! Amounts in grosze, the integer unit every Przelewy24 amount is expressed in.

use laravel::numeric::Decimal;

/// A decimal amount in grosze, rounded half away from zero like PHP's `round` when it carries more
/// than two fractional digits; `None` for an amount that does not fit.
pub fn to_grosze(amount: &Decimal) -> Option<i64> {
    let hundred: Decimal = 100.into();
    let scaled = amount * &hundred;

    if scaled.is_integer() {
        return scaled.to_i64();
    }

    let half: Decimal = "0.5".parse().ok()?;
    let rounded = if scaled < Decimal::default() {
        scaled - half
    } else {
        scaled + half
    };

    rounded.to_i64()
}

/// Grosze as an exact decimal amount in złoty.
pub fn from_grosze(grosze: i64) -> Decimal {
    let sign = if grosze < 0 { "-" } else { "" };
    let grosze = grosze.unsigned_abs();

    format!("{sign}{}.{:02}", grosze / 100, grosze % 100)
        .parse()
        .expect("a formatted amount parses")
}

/// `12,34 zł`, for pages and comments.
pub fn format(grosze: i64) -> String {
    let sign = if grosze < 0 { "-" } else { "" };
    let grosze = grosze.unsigned_abs();

    format!("{sign}{},{:02} zł", grosze / 100, grosze % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decimal(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn converts_exact_amounts() {
        assert_eq!(to_grosze(&decimal("123.45")), Some(12_345));
        assert_eq!(to_grosze(&decimal("123.4500")), Some(12_345));
        assert_eq!(to_grosze(&decimal("0")), Some(0));
        assert_eq!(to_grosze(&decimal("19999999.99")), Some(1_999_999_999));
    }

    #[test]
    fn rounds_sub_grosz_fractions_half_away_from_zero() {
        assert_eq!(to_grosze(&decimal("10.005")), Some(1_001));
        assert_eq!(to_grosze(&decimal("10.0049")), Some(1_000));
        assert_eq!(to_grosze(&decimal("-10.005")), Some(-1_001));
    }

    #[test]
    fn formats_back_exactly() {
        assert_eq!(from_grosze(12_345).to_string(), "123.45");
        assert_eq!(from_grosze(5).to_string(), "0.05");
        assert_eq!(format(12_345), "123,45 zł");
    }
}
