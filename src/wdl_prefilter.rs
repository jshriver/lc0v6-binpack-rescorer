/// Skips positions your lc0 WDL-derived cp already calls unambiguously
/// decided, before they reach the expensive UCI rescore pool.
///
/// Deliberately conservative: `decided_cp_threshold` should sit well beyond
/// where the one-good-move filter would ever engage (v6's widest branch
/// fires around 150-200cp), not near it -- this is a coarse compute-saver,
/// not a second opinion on the filtering decision itself. Comparing lc0's
/// WDL-cp against Stockfish's own scale is only valid because it's fit to
/// current Stockfish's WDL model; if that stops being true, this threshold
/// stops meaning what it says.
pub struct WdlPreFilter {
    pub decided_cp_threshold: i16,
}

impl WdlPreFilter {
    /// Returns true if the position should be skipped (not sent to the
    /// scorer). None/missing wdl_cp always passes through -- absence of a
    /// value is not evidence the position is decided.
    pub fn should_skip(&self, wdl_cp: Option<i16>) -> bool {
        match wdl_cp {
            Some(cp) => cp.unsigned_abs() >= self.decided_cp_threshold.unsigned_abs(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_decided_positions_only() {
        let f = WdlPreFilter {
            decided_cp_threshold: 1000,
        };
        assert!(!f.should_skip(Some(200)));
        assert!(!f.should_skip(None));
        assert!(f.should_skip(Some(1200)));
        assert!(f.should_skip(Some(-1500)));
    }
}