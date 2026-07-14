use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Deserialize;

fn default_workers() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}
fn default_extension() -> String {
    "binpack".to_string()
}
fn default_output_suffix() -> String {
    "-v2".to_string()
}
fn default_depth() -> u32 {
    6
}
fn default_hash_mb() -> u32 {
    32
}
fn default_early_ply_skip() -> i32 {
    16
}

#[derive(Debug, Deserialize)]
pub struct WdlPreFilterConfig {
    pub decided_cp_threshold: i16,
}
impl Default for WdlPreFilterConfig {
    fn default() -> Self {
        Self {
            decided_cp_threshold: 1200,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct OneGoodMoveFilterConfig {
    pub equal_threshold_cp: i32,
    pub decisive_threshold_cp: i32,
    pub swing_threshold_cp: i32,
}
impl Default for OneGoodMoveFilterConfig {
    fn default() -> Self {
        Self {
            equal_threshold_cp: 100,
            decisive_threshold_cp: 150,
            swing_threshold_cp: 200,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Config {
    pub engine_path: PathBuf,
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,

    #[serde(default = "default_extension")]
    pub input_extension: String,
    #[serde(default = "default_output_suffix")]
    pub output_suffix: String,

    #[serde(default = "default_depth")]
    pub depth: u32,
    #[serde(default = "default_workers")]
    pub workers: usize,
    #[serde(default = "default_hash_mb")]
    pub hash_mb: u32,
    #[serde(default = "default_early_ply_skip")]
    pub early_ply_skip: i32,

    #[serde(default)]
    pub wdl_prefilter: WdlPreFilterConfig,
    #[serde(default)]
    pub one_good_move_filter: OneGoodMoveFilterConfig,
}

impl Config {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {:?}", path))?;
        let cfg: Config = serde_json::from_str(&text)
            .with_context(|| format!("parsing config file {:?} as JSON", path))?;
        Ok(cfg)
    }

    /// A fully-populated example config with the recommended defaults we
    /// landed on, minus the three paths only you can fill in. Written by
    /// `--init-config`. See CONFIG_GUIDE.md for what every field means.
    pub fn example_json() -> String {
        format!(
            r#"{{
  "engine_path": "/path/to/stockfish",
  "input_dir": "/path/to/unfiltered-binpacks",
  "output_dir": "/path/to/filtered-binpacks",

  "input_extension": "{ext}",
  "output_suffix": "{suffix}",

  "depth": {depth},
  "workers": {workers},
  "hash_mb": {hash_mb},
  "early_ply_skip": {early_ply_skip},

  "wdl_prefilter": {{
    "decided_cp_threshold": {wdl_threshold}
  }},

  "one_good_move_filter": {{
    "equal_threshold_cp": {ogm_equal},
    "decisive_threshold_cp": {ogm_decisive},
    "swing_threshold_cp": {ogm_swing}
  }}
}}
"#,
            ext = default_extension(),
            suffix = default_output_suffix(),
            depth = default_depth(),
            workers = default_workers(),
            hash_mb = default_hash_mb(),
            early_ply_skip = default_early_ply_skip(),
            wdl_threshold = WdlPreFilterConfig::default().decided_cp_threshold,
            ogm_equal = OneGoodMoveFilterConfig::default().equal_threshold_cp,
            ogm_decisive = OneGoodMoveFilterConfig::default().decisive_threshold_cp,
            ogm_swing = OneGoodMoveFilterConfig::default().swing_threshold_cp,
        )
    }
}