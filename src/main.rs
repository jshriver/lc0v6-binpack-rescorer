mod config;
mod io;
mod onegoodmove;
mod pipeline;
mod pool;
mod prepass;
mod types;
mod uci_worker;
mod wdl_prefilter;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

use config::Config;
use pipeline::run_pipeline_on_file;

fn print_usage() {
    eprintln!(
        "usage:\n  \
         nnue-rescore --init-config <path.json>   # write a starter config with recommended defaults\n  \
         nnue-rescore --config <path.json>        # run over every file in input_dir, write to output_dir\n\n\
         See CONFIG_GUIDE.md for what each config field means."
    );
}

fn main() -> Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();

    if raw.len() != 2 || (raw[0] != "--config" && raw[0] != "--init-config") {
        print_usage();
        bail!("expected exactly --config <path> or --init-config <path>");
    }

    if raw[0] == "--init-config" {
        let path = PathBuf::from(&raw[1]);
        std::fs::write(&path, Config::example_json())
            .with_context(|| format!("writing example config to {:?}", path))?;
        eprintln!(
            "📝 wrote {:?} -- edit engine_path / input_dir / output_dir, \
             then run: nnue-rescore --config {:?}",
            path, path
        );
        return Ok(());
    }

    let config_path = PathBuf::from(&raw[1]);
    let cfg = Config::load(&config_path)?;

    if !cfg.input_dir.is_dir() {
        bail!("input_dir {:?} is not a directory", cfg.input_dir);
    }

    // Create output_dir (and any missing parents) if it doesn't already
    // exist. `create_dir_all` is a no-op if it's already there, so this is
    // always safe to call, whether this is a fresh run or a resumed one.
    std::fs::create_dir_all(&cfg.output_dir)
        .with_context(|| format!("creating output_dir {:?}", cfg.output_dir))?;

    let files = io::list_input_files(&cfg.input_dir, &cfg.input_extension)?;
    if files.is_empty() {
        eprintln!(
            "🤷 no *.{} files found in {:?} -- nothing to do",
            cfg.input_extension, cfg.input_dir
        );
        return Ok(());
    }
    eprintln!("🔍 found {} file(s) to process", files.len());

    let mut total_written = 0u64;
    let mut total_rows = 0u64;
    let mut total_skipped = 0u64;

    for (i, input_path) in files.iter().enumerate() {
        let output_path = io::output_path_for(input_path, &cfg.output_dir, &cfg.output_suffix);

        // Resume support: if the output file already exists, this input was
        // already processed by a previous run -- skip it rather than
        // redoing (and re-spawning engines for) work we already have.
        // pipeline.rs only ever creates this file via a write-to-temp +
        // atomic rename, so if it's here, it's a complete, valid file, not
        // a partial one left behind by a killed run.
        if output_path.is_file() {
            eprintln!(
                "⏭️  [{}/{}] {:?} -> {:?} (already exists, skipping)",
                i + 1,
                files.len(),
                input_path,
                output_path
            );
            total_skipped += 1;
            continue;
        }

        eprintln!(
            "⚙️  [{}/{}] {:?} -> {:?}",
            i + 1,
            files.len(),
            input_path,
            output_path
        );

        let stats = run_pipeline_on_file(&cfg, input_path, &output_path)?;
        eprintln!(
            "  ✅ {} rows | ♟️  {} games ({} std, {} non-std) | {} early-ply dropped | \
             {} wdl-prefiltered | {} scored | {} kept after one-good-move | \
             {} written ({} skipped: no pv1)",
            stats.rows_seen,
            stats.num_games,
            stats.num_standard_games,
            stats.num_non_standard_games,
            stats.early_ply_dropped,
            stats.wdl_prefiltered,
            stats.scored,
            stats.kept_after_ogm,
            stats.written,
            stats.skipped_missing_pv1,
        );

        total_rows += stats.rows_seen;
        total_written += stats.written;
    }

    eprintln!(
        "🏁 done: {} file(s) processed, {} skipped (already existed), \
         {} input rows -> {} output rows in {:?}",
        files.len() - total_skipped as usize,
        total_skipped,
        total_rows,
        total_written,
        cfg.output_dir
    );

    Ok(())
}