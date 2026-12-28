//! Volume settings of clips and lanes, in decibels.

/// The lowest setting, which is silent.
pub const MIN_GAIN_DB: f64 = -60.0;
pub const MAX_GAIN_DB: f64 = 12.0;

/// What samples are multiplied with for a setting of `db`.
pub fn gain_factor(db: f64) -> f64 {
    if db <= MIN_GAIN_DB {
        0.0
    } else {
        10f64.powf(db.min(MAX_GAIN_DB) / 20.0)
    }
}

pub(crate) fn is_unity(db: &f64) -> bool {
    *db == 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors_of_decibels() {
        assert_eq!(gain_factor(0.0), 1.0);
        assert!((gain_factor(-20.0) - 0.1).abs() < 1e-12);
        assert!((gain_factor(6.0) - 1.995).abs() < 1e-3);
        assert_eq!(gain_factor(MIN_GAIN_DB), 0.0);
        assert_eq!(gain_factor(f64::NEG_INFINITY), 0.0);
        assert_eq!(gain_factor(100.0), gain_factor(MAX_GAIN_DB));
    }
}
