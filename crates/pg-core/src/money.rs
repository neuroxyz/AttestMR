//! Money as integer micro-dollars, so budget comparisons don't drift the way
//! summed floats do.

use std::borrow::Cow;
use std::fmt;
use std::ops::{Add, AddAssign};

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Usd {
    micros: i64,
}

impl Usd {
    pub const ZERO: Usd = Usd { micros: 0 };

    pub fn from_micros(micros: i64) -> Self {
        Self { micros }
    }

    /// Rounds to the nearest micro-dollar; non-finite input becomes zero.
    pub fn from_dollars(dollars: f64) -> Self {
        if !dollars.is_finite() {
            return Self::ZERO;
        }
        // Saturating cast: amounts beyond i64 micro-dollars are not meaningful budgets.
        Self {
            micros: (dollars * 1_000_000.0).round() as i64,
        }
    }

    pub fn micros(self) -> i64 {
        self.micros
    }

    pub fn dollars(self) -> f64 {
        self.micros as f64 / 1_000_000.0
    }
}

impl Add for Usd {
    type Output = Usd;
    fn add(self, rhs: Usd) -> Usd {
        Usd {
            micros: self.micros.saturating_add(rhs.micros),
        }
    }
}

impl AddAssign for Usd {
    fn add_assign(&mut self, rhs: Usd) {
        *self = *self + rhs;
    }
}

impl std::iter::Sum for Usd {
    fn sum<I: Iterator<Item = Usd>>(iter: I) -> Usd {
        iter.fold(Usd::ZERO, Add::add)
    }
}

impl fmt::Display for Usd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${:.4}", self.dollars())
    }
}

impl Serialize for Usd {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(self.dollars())
    }
}

impl<'de> Deserialize<'de> for Usd {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let dollars = f64::deserialize(d)?;
        if !dollars.is_finite() || dollars < 0.0 {
            return Err(serde::de::Error::custom(
                "amount must be a non-negative number of US dollars",
            ));
        }
        Ok(Usd::from_dollars(dollars))
    }
}

impl JsonSchema for Usd {
    fn schema_name() -> Cow<'static, str> {
        "Usd".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "number",
            "minimum": 0,
            "description": "Amount in US dollars"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_exact() {
        let total: Usd = std::iter::repeat_n(Usd::from_dollars(0.1), 10).sum();
        assert_eq!(total, Usd::from_dollars(1.0));
    }

    #[test]
    fn negative_amounts_are_rejected() {
        assert!(serde_json::from_str::<Usd>("-1.0").is_err());
    }
}
