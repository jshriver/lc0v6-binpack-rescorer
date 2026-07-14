use std::path::PathBuf;
use std::thread;

use anyhow::Result;
use crossbeam_channel::bounded;

use crate::config::Config;
use crate::io::{read_input_file, write_output_file};
use crate::onegoodmove::OneGoodMoveFilter;
use crate::pool::{run_pool, PoolConfig};
use crate::prepass::PrePass;
use crate::types::{OutputRow, Scored};
use crate::wdl_prefilter::WdlPreFilter;

#[derive(Debug, Default)]
pub struct FileStats {
    pub rows_seen: u64,
    pub num_games: u64,
    pub num_standard_games: u64,
    pub num_non_standard_games: u64,
    pub early_ply_dropped: u64,
    pub wdl_prefiltered: u64,
    pub sent_to_scorer: u64,
    pub scored: u64,
    pub kept_after_ogm: u64,
    pub written: u64,
    pub skipped_missing_pv1: u64,
}

/// Runs the full pipeline over one input file and writes the surviving
/// records to `output_path`. Spawns its own engine pool (see pool.rs) for
/// the duration of this file; simple and correct, at the cost of respawning
/// `workers` Stockfish processes per file -- worth revisiting into a
/// persistent cross-file pool only if process-spawn overhead ever shows up
/// as a meaningful fraction of your total runtime (it won't, next to
/// depth-N search time, unless your binpacks are unusually small).
pub fn run_pipeline_on_file(
    cfg: &Config,
    input_path: &PathBuf,
    output_path: &PathBuf,
) -> Result<FileStats> {
    let mut stats = FileStats::default();

    // --- 1. Pre-pass ---------------------------------------------------
    let rows = read_input_file(input_path)?;
    stats.rows_seen = rows.len() as u64;

    let mut prepass = PrePass::new(cfg.early_ply_skip);
    let wdl_filter = WdlPreFilter {
        decided_cp_threshold: cfg.wdl_prefilter.decided_cp_threshold,
    };

    let mut survivors = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        let Some(item) = prepass.feed(idx as u64, row) else {
            continue;
        };
        if wdl_filter.should_skip(item.wdl_cp) {
            stats.wdl_prefiltered += 1;
            continue;
        }
        survivors.push(item);
    }

    let pp_stats = prepass.stats();
    stats.num_games = pp_stats.num_games;
    stats.num_standard_games = pp_stats.num_standard_games;
    stats.num_non_standard_games = pp_stats.num_non_standard_games;
    stats.early_ply_dropped = pp_stats.num_early_plies;
    stats.sent_to_scorer = survivors.len() as u64;

    // --- 2. UCI scoring pool --------------------------------------------
    let pool_config = PoolConfig {
        engine_path: cfg.engine_path.clone(),
        num_workers: cfg.workers,
        depth: cfg.depth,
        hash_mb: cfg.hash_mb,
        threads_per_instance: 1,
        max_retries: 2,
    };

    let (work_tx, work_rx) = bounded(cfg.workers.max(1) * 4);
    let (result_tx, result_rx) = bounded(cfg.workers.max(1) * 4);

    let feeder = thread::spawn(move || {
        for item in survivors {
            if work_tx.send(item).is_err() {
                break;
            }
        }
    });
    let pool_handle = thread::spawn(move || run_pool(pool_config, work_rx, result_tx));

    let mut scored: Vec<Scored> = Vec::new();
    for result in result_rx.iter() {
        scored.push(result);
    }
    feeder.join().expect("feeder thread panicked");
    pool_handle.join().expect("pool thread panicked");
    stats.scored = scored.len() as u64;

    // --- 3. One-good-move filter (pure, order-independent) --------------
    let ogm_filter = OneGoodMoveFilter {
        equal_threshold: cfg.one_good_move_filter.equal_threshold_cp,
        decisive_threshold: cfg.one_good_move_filter.decisive_threshold_cp,
        swing_threshold: cfg.one_good_move_filter.swing_threshold_cp,
    };
    let mut kept: Vec<Scored> = scored
        .into_iter()
        .filter(|s| !ogm_filter.should_filter_out(s))
        .collect();
    stats.kept_after_ogm = kept.len() as u64;

    // --- 4. Restore game-contiguous order, then write --------------------
    kept.sort_by_key(|s| s.id);

    let mut out_rows = Vec::with_capacity(kept.len());
    for s in &kept {
        let (Some(mv), Some(score)) = (s.pv1_move(), s.pv1_score_cp()) else {
            stats.skipped_missing_pv1 += 1;
            continue;
        };
        out_rows.push(OutputRow {
            id: s.id,
            game_id: s.game_id,
            fen: s.fen.clone(),
            ply: s.ply,
            r#move: mv.to_string(),
            score,
            game_result: s.game_result,
            wdl_cp: s.wdl_cp,
        });
    }
    stats.written = out_rows.len() as u64;

    write_output_file(output_path, &out_rows)?;

    Ok(stats)
}