use crate::types::{InputRow, PrePassed};

const STANDARD_STARTPOS_PREFIX: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq";

#[derive(Debug, Default, Clone)]
pub struct PrePassStats {
    pub num_positions_seen: u64,
    pub num_games: u64,
    pub num_standard_games: u64,
    pub num_non_standard_games: u64,
    pub num_early_plies: u64,
    pub num_game_start_markers: u64,
    pub num_survived: u64,
}

pub struct PrePass {
    early_ply_skip: i32,
    prev_ply: i32,
    game_id: u64,
    seen_any: bool,
    stats: PrePassStats,
}

impl PrePass {
    pub fn new(early_ply_skip: i32) -> Self {
        Self {
            early_ply_skip,
            prev_ply: i32::MIN,
            game_id: 0,
            seen_any: false,
            stats: PrePassStats::default(),
        }
    }

    pub fn stats(&self) -> &PrePassStats {
        &self.stats
    }

    /// Feed one input row in original stream order. Returns Some(PrePassed)
    /// if the position survives to the scoring stage, None if it's filtered
    /// here (game-start marker or early ply) -- mirrors v6's elif chain:
    /// a game-boundary row is always dropped, and only if it *isn't* a
    /// boundary do we check the ply-skip threshold.
    pub fn feed(&mut self, id: u64, row: &InputRow) -> Option<PrePassed> {
        self.stats.num_positions_seen += 1;

        let is_boundary = self.seen_any && row.ply < self.prev_ply;
        self.seen_any = true;
        self.prev_ply = row.ply;

        if is_boundary {
            self.game_id += 1;
            self.stats.num_games += 1;
            self.stats.num_game_start_markers += 1;
            if row.fen.starts_with(STANDARD_STARTPOS_PREFIX) {
                self.stats.num_standard_games += 1;
            } else {
                self.stats.num_non_standard_games += 1;
            }
            return None; // game-start marker row itself is always dropped
        }

        if self.stats.num_games == 0 {
            // first game in the stream never triggers the boundary branch
            // above (nothing to compare prev_ply against yet); count it here
            // once, on its first row, so num_games/standard counts still
            // reflect every game including the first.
            self.stats.num_games = 1;
            if row.fen.starts_with(STANDARD_STARTPOS_PREFIX) {
                self.stats.num_standard_games += 1;
            } else {
                self.stats.num_non_standard_games += 1;
            }
        }

        if row.ply <= self.early_ply_skip {
            self.stats.num_early_plies += 1;
            return None;
        }

        self.stats.num_survived += 1;
        Some(PrePassed {
            id,
            game_id: self.game_id,
            fen: row.fen.clone(),
            ply: row.ply,
            wdl_cp: row.wdl_cp,
            game_result: row.game_result,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(fen: &str, ply: i32) -> InputRow {
        InputRow {
            fen: fen.to_string(),
            ply,
            wdl_cp: None,
            game_result: 0.0,
        }
    }

    const STD: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
    const MID: &str = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3";

    #[test]
    fn drops_early_plies_and_keeps_later_ones() {
        let mut pp = PrePass::new(16);
        assert!(pp.feed(0, &row(STD, 1)).is_none()); // early ply
        assert!(pp.feed(1, &row(MID, 20)).is_some()); // past skip
        assert_eq!(pp.stats().num_early_plies, 1);
        assert_eq!(pp.stats().num_survived, 1);
    }

    #[test]
    fn detects_game_boundary_and_assigns_game_ids() {
        let mut pp = PrePass::new(0);
        // game 0: first row is the standard startpos -> counted standard.
        let a = pp.feed(0, &row(STD, 20)).unwrap();
        let b = pp.feed(1, &row(MID, 25)).unwrap();
        // ply drops -> new game; boundary row's own fen (non-standard here)
        // is what gets classified, same as v6's check on the triggering row.
        assert!(pp.feed(2, &row(MID, 1)).is_none());
        let c = pp.feed(3, &row(MID, 20)).unwrap();

        assert_eq!(a.game_id, 0);
        assert_eq!(b.game_id, 0);
        assert_eq!(c.game_id, 1);
        assert_eq!(pp.stats().num_games, 2);
        assert_eq!(pp.stats().num_standard_games, 1); // game 0 only
        assert_eq!(pp.stats().num_non_standard_games, 1); // game 1's boundary row
    }
}