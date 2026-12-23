//! Exact decimal ↔ smallest-unit arithmetic. Token amounts don't fit floats:
//! NEAR has 24 decimals.

use num_bigint::BigUint;

/// A non-negative decimal number, `digits / 10^scale`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decimal {
    pub digits: BigUint,
    pub scale: u32,
}

pub fn pow10(exponent: u32) -> BigUint {
    BigUint::from(10u8).pow(exponent)
}

pub fn div_ceil(value: &BigUint, by: &BigUint) -> BigUint {
    (value + by - 1u8) / by
}

impl Decimal {
    /// Parses a plain decimal such as `0.5` or `100`. Commas are accepted as
    /// thousands separators, which 1Click uses in its formatted amounts.
    pub fn parse(input: &str) -> Option<Self> {
        let cleaned = input.trim().replace(',', "");
        let (integer, fraction) = cleaned.split_once('.').unwrap_or((&cleaned, ""));
        let digits = format!("{integer}{fraction}");
        if integer.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            digits: digits.parse().ok()?,
            scale: fraction.len() as u32,
        })
    }

    pub fn is_zero(&self) -> bool {
        self.digits == BigUint::from(0u8)
    }

    /// Smallest units at `decimals`, dropping what is finer than one unit.
    pub fn to_units(&self, decimals: u8) -> BigUint {
        &self.digits * pow10(decimals.into()) / pow10(self.scale)
    }

    pub fn fits(&self, decimals: u8) -> bool {
        self.to_units(decimals) * pow10(self.scale) == &self.digits * pow10(decimals.into())
    }

    pub fn to_f64(&self) -> f64 {
        self.to_string().parse().unwrap_or(0.0)
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let digits = format!(
            "{:0>width$}",
            self.digits.to_string(),
            width = self.scale as usize + 1
        );
        let (integer, fraction) = digits.split_at(digits.len() - self.scale as usize);
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            f.write_str(integer)
        } else {
            write!(f, "{integer}.{fraction}")
        }
    }
}

/// Smallest units as a human amount, with every digit.
pub fn format_units(units: &BigUint, decimals: u8) -> String {
    Decimal {
        digits: units.clone(),
        scale: decimals.into(),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints_decimals() {
        for (input, shown) in [
            ("0.5", "0.5"),
            ("100", "100"),
            ("1.500", "1.5"),
            ("1,234.5", "1234.5"),
            ("0.000000000000000000000001", "0.000000000000000000000001"),
        ] {
            assert_eq!(Decimal::parse(input).unwrap().to_string(), shown);
        }
        for input in ["", ".5", "-1", "1e5", "abc", "1.2.3"] {
            assert_eq!(Decimal::parse(input), None, "{input:?}");
        }
    }

    #[test]
    fn converts_to_units() {
        let amount = Decimal::parse("0.1234567").unwrap();
        assert_eq!(amount.to_units(6), BigUint::from(123_456u32));
        assert!(!amount.fits(6));
        assert!(amount.fits(7));
        assert_eq!(format_units(&amount.to_units(24), 24), "0.1234567");
    }
}
