use std::collections::HashMap;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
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

/// How often (at most) to print an in-progress status line while the
/// scoring pool is chewing through a file. Also always prints once more
/// on completion, regardless of timing, so the 100% line always shows.
const PROGRESS_PRINT_INTERVAL: Duration = Duration::from_secs(2);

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

    // How many surviving positions remain per game, so we know exactly
    // when a game's last position comes back from the pool. Built here,
    // before `survivors` is moved into the feeder thread below.
    let mut games_remaining: HashMap<u64, u64> = HashMap::new();
    for item in &survivors {
        *games_remaining.entry(item.game_id).or_insert(0) += 1;
    }
    let total_games_to_score = games_remaining.len() as u64;
    let total_positions_to_score = survivors.len() as u64;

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
    let mut games_done: u64 = 0;
    let progress_start = Instant::now();
    let mut last_print = progress_start;

    for result in result_rx.iter() {
        if let Some(remaining) = games_remaining.get_mut(&result.game_id) {
            *remaining -= 1;
            if *remaining == 0 {
                games_done += 1;
                games_remaining.remove(&result.game_id);
            }
        }
        scored.push(result);

        let is_last = scored.len() as u64 == total_positions_to_score;
        if is_last || last_print.elapsed() >= PROGRESS_PRINT_INTERVAL {
            print_progress(
                scored.len() as u64,
                total_positions_to_score,
                games_done,
                total_games_to_score,
                progress_start.elapsed(),
            );
            last_print = Instant::now();
        }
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

    // Write to a temp sibling file first, then atomically rename it into
    // place. This is what makes resuming (see main.rs's output_path.is_file()
    // check) safe: `output_path` only ever comes into existence at the
    // instant the fully-written file is ready, so a run that gets killed
    // mid-write never leaves behind a partial file that a later run would
    // mistake for "already processed". `fs::rename` is atomic on the same
    // filesystem on both Unix and Windows.
    let tmp_path = {
        let mut os = output_path.clone().into_os_string();
        os.push(".tmp");
        PathBuf::from(os)
    };
    write_output_file(&tmp_path, &out_rows)?;
    std::fs::rename(&tmp_path, output_path).with_context(|| {
        format!(
            "renaming temp output {:?} to final path {:?}",
            tmp_path, output_path
        )
    })?;

    Ok(stats)
}

/// Prints one throttled progress line while a file's positions are being
/// scored. `positions_done` includes results that were dropped by the
/// engine pool after exhausting retries (see pool.rs) -- it tracks
/// "results returned", not "results kept", so it will always reach
/// `positions_total` even if some positions failed to score.
fn print_progress(
    positions_done: u64,
    positions_total: u64,
    games_done: u64,
    games_total: u64,
    elapsed: Duration,
) {
    let elapsed_secs = elapsed.as_secs_f64().max(0.001);
    let rate = positions_done as f64 / elapsed_secs;
    let pct = if positions_total > 0 {
        (positions_done as f64 / positions_total as f64) * 100.0
    } else {
        100.0
    };

    let is_done = positions_total > 0 && positions_done >= positions_total;

    let eta = if rate > 0.0 && !is_done {
        let remaining = positions_total - positions_done;
        Some(Duration::from_secs_f64(remaining as f64 / rate))
    } else {
        None
    };
    let eta_str = match eta {
        Some(d) => format!(" | ⏳ ~{} left", format_duration(d)),
        None => String::new(),
    };

    let lead = if is_done { "✅" } else { "🎯" };

    eprintln!(
        "  {lead} {}/{} positions ({:.1}%) | ♟️  {}/{} games done | 📊 {:.1} pos/sec{}",
        positions_done, positions_total, pct, games_done, games_total, rate, eta_str
    );
}

fn format_duration(d: Duration) -> String {
    let total_secs = d.as_secs();
    if total_secs < 60 {
        format!("{total_secs}s")
    } else if total_secs < 3600 {
        format!("{}m{}s", total_secs / 60, total_secs % 60)
    } else {
        format!("{}h{}m", total_secs / 3600, (total_secs % 3600) / 60)
    }
}