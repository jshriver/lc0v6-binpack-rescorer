use crate::types::Scored;

/// Faithful port of nnue-data's csv_filter_v6 one-good-move logic. Operates
/// purely on a single Scored record's pv1/pv2 -- no state, no ordering
/// requirement, safe to run on results as they arrive from the pool in any
/// order.
///
/// Thresholds default to v6's own values (100/150/200 cp). Kept as fields,
/// not constants, so depth-conditioned or win-probability-space variants can
/// be swapped in later without touching the branch structure.
pub struct OneGoodMoveFilter {
    pub equal_threshold: i32,    // v6: 100
    pub decisive_threshold: i32, // v6: 150
    pub swing_threshold: i32,    // v6: 200
}

impl Default for OneGoodMoveFilter {
    fn default() -> Self {
        Self {
            equal_threshold: 100,
            decisive_threshold: 150,
            swing_threshold: 200,
        }
    }
}

impl OneGoodMoveFilter {
    /// Returns true if this position should be filtered out as "only one
    /// good move" (i.e. pv1 vs pv2 shows a tactical cliff rather than a
    /// genuine positional choice). If pv2 is missing (forced move, only one
    /// legal move, or engine didn't report a second line), the position is
    /// kept -- there's no second move to compare against.
    pub fn should_filter_out(&self, scored: &Scored) -> bool {
        let (Some(s1), Some(s2)) = (scored.pv1_score_cp(), scored.pv2_score_cp()) else {
            return false;
        };

        // best move about equal, 2nd best move loses
        if s1.abs() < self.equal_threshold && s2.abs() > self.decisive_threshold {
            return true;
        }
        // best move gains advantage, 2nd best move only equalizes
        if s1.abs() > self.decisive_threshold && s2.abs() < self.equal_threshold {
            return true;
        }
        // best two moves favor different sides
        if (s1 > 0) != (s2 > 0) {
            if s1.abs() > self.decisive_threshold && s2.abs() > self.decisive_threshold {
                return true;
            }
            if (s1 - s2).abs() > self.swing_threshold {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PvInfo;

    fn scored_with(pv1_cp: i32, pv2_cp: i32) -> Scored {
        Scored {
            id: 0,
            game_id: 0,
            fen: String::new(),
            ply: 30,
            wdl_cp: None,
            game_result: 0.0,
            depth: 6,
            pv1: Some(PvInfo {
                score_cp: Some(pv1_cp),
                score_mate: None,
                pv: vec!["e2e4".into()],
            }),
            pv2: Some(PvInfo {
                score_cp: Some(pv2_cp),
                score_mate: None,
                pv: vec!["d2d4".into()],
            }),
        }
    }

    #[test]
    fn filters_one_good_move_equal_vs_losing() {
        let f = OneGoodMoveFilter::default();
        assert!(f.should_filter_out(&scored_with(20, 200)));
    }

    #[test]
    fn filters_winning_vs_equalizing() {
        let f = OneGoodMoveFilter::default();
        assert!(f.should_filter_out(&scored_with(300, 10)));
    }

    #[test]
    fn keeps_genuinely_balanced_position() {
        let f = OneGoodMoveFilter::default();
        assert!(!f.should_filter_out(&scored_with(30, 45)));
    }

    #[test]
    fn keeps_decisively_won_either_way() {
        let f = OneGoodMoveFilter::default();
        assert!(!f.should_filter_out(&scored_with(900, 850)));
    }

    #[test]
    fn filters_opposite_signs_both_large() {
        let f = OneGoodMoveFilter::default();
        assert!(f.should_filter_out(&scored_with(300, -250)));
    }

    #[test]
    fn keeps_when_pv2_missing() {
        let f = OneGoodMoveFilter::default();
        let mut s = scored_with(50, 0);
        s.pv2 = None;
        assert!(!f.should_filter_out(&s));
    }
}