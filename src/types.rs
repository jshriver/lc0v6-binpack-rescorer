/// One record as read from a `.binpack` file, matching your binpack.rs
/// TrainingDataEntry field mapping. See io.rs for the exact conversion.
#[derive(Debug, Clone)]
pub struct InputRow {
    pub fen: String,
    pub ply: i32,
    /// entry.score from the binpack -- already q_to_cp / syzygy-aware, per
    /// your converter.
    pub wdl_cp: Option<i16>,
    /// entry.result from the binpack -- already syzygy-corrected.
    pub game_result: f32,
}

/// InputRow plus everything the pre-pass derives from sequential context.
/// This is what actually gets sent into the scoring pool.
#[derive(Debug, Clone)]
pub struct PrePassed {
    /// Original line-order index. This is the only thing that lets us
    /// restore game-contiguous order after the scoring pool returns results
    /// out of order.
    pub id: u64,
    pub game_id: u64,
    pub fen: String,
    pub ply: i32,
    pub wdl_cp: Option<i16>,
    pub game_result: f32,
}

/// One PV line from a MultiPV search.
#[derive(Debug, Clone, Default)]
pub struct PvInfo {
    pub score_cp: Option<i32>,
    pub score_mate: Option<i32>,
    pub pv: Vec<String>,
}

/// A PrePassed record after depth-N MultiPV-2 rescoring.
#[derive(Debug, Clone)]
pub struct Scored {
    pub id: u64,
    pub game_id: u64,
    pub fen: String,
    pub ply: i32,
    pub wdl_cp: Option<i16>,
    pub game_result: f32,
    #[allow(dead_code)]
    pub depth: u32,
    pub pv1: Option<PvInfo>,
    pub pv2: Option<PvInfo>,
}

impl Scored {
    /// Collapse a PV's cp-or-mate score into a single signed cp value, the
    /// way v6's CSV output does (mate scores get a large magnitude so
    /// sign/ordering comparisons still work without special-casing mate
    /// everywhere downstream). 30000 keeps well clear of i16 overflow if
    /// this ever gets narrowed later.
    fn pv_score_cp(pv: &Option<PvInfo>) -> Option<i32> {
        let pv = pv.as_ref()?;
        if let Some(mate) = pv.score_mate {
            let mag = 30000 - mate.unsigned_abs() as i32;
            return Some(if mate >= 0 { mag } else { -mag });
        }
        pv.score_cp
    }

    pub fn pv1_score_cp(&self) -> Option<i32> {
        Self::pv_score_cp(&self.pv1)
    }

    pub fn pv2_score_cp(&self) -> Option<i32> {
        Self::pv_score_cp(&self.pv2)
    }

    pub fn pv1_move(&self) -> Option<&str> {
        self.pv1.as_ref()?.pv.first().map(|s| s.as_str())
    }
}

/// Final surviving record, ready to be written back out as a binpack entry.
#[derive(Debug, Clone)]
pub struct OutputRow {
    #[allow(dead_code)]
    pub id: u64,
    #[allow(dead_code)]
    pub game_id: u64,
    pub fen: String,
    pub ply: i32,
    /// Rescored best move (from pv1), in UCI notation -- this is what NNUE
    /// training actually uses, not the original lc0 game move.
    pub r#move: String,
    /// Rescored cp score (from pv1). Mate scores are converted to a large
    /// signed cp value (see Scored::pv1_score_cp) so downstream consumers
    /// get a single numeric field, matching v6's CSV shape.
    pub score: i32,
    pub game_result: f32,
    #[allow(dead_code)]
    pub wdl_cp: Option<i16>,
}