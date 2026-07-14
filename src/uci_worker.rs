use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};

use crate::types::{PrePassed, PvInfo, Scored};

/// One Stockfish process, driven over stdin/stdout via plain UCI -- no
/// custom commands, works against any current release binary. Owned by a
/// single dedicated OS thread (see pool.rs), not meant to cross threads.
pub struct UciWorker {
    engine_path: PathBuf,
    hash_mb: u32,
    threads: u32,
    depth: u32,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl UciWorker {
    pub fn spawn(engine_path: &Path, hash_mb: u32, threads: u32, depth: u32) -> Result<Self> {
        let mut child = Command::new(engine_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn engine at {:?}", engine_path))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("engine child has no stdin handle"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| anyhow!("engine child has no stdout handle"))?,
        );

        let mut worker = Self {
            engine_path: engine_path.to_path_buf(),
            hash_mb,
            threads,
            depth,
            child,
            stdin,
            stdout,
        };
        worker.init()?;
        Ok(worker)
    }

    fn init(&mut self) -> Result<()> {
        self.send("uci")?;
        self.wait_for("uciok", Duration::from_secs(10))?;
        // Threads=1 per instance: parallelism comes from process count in
        // the pool, not from Stockfish's own SMP search.
        self.send(&format!("setoption name Threads value {}", self.threads))?;
        self.send(&format!("setoption name Hash value {}", self.hash_mb))?;
        self.send("setoption name MultiPV value 2")?;
        self.send("ucinewgame")?;
        self.send("isready")?;
        self.wait_for("readyok", Duration::from_secs(10))?;
        Ok(())
    }

    fn send(&mut self, cmd: &str) -> Result<()> {
        writeln!(self.stdin, "{cmd}").context("write to engine stdin failed")?;
        self.stdin.flush().context("flush engine stdin failed")?;
        Ok(())
    }

    fn wait_for(&mut self, token: &str, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        let mut line = String::new();
        loop {
            if start.elapsed() > timeout {
                return Err(anyhow!("timed out waiting for '{token}' from engine"));
            }
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .context("read from engine stdout failed")?;
            if n == 0 {
                return Err(anyhow!("engine stdout closed while waiting for '{token}'"));
            }
            if line.trim_start().starts_with(token) {
                return Ok(());
            }
        }
    }

    /// Score one pre-passed position at the worker's fixed depth, MultiPV 2.
    /// Carries every field from `item` through into the Scored result so no
    /// downstream lookup/join is needed.
    pub fn score(&mut self, item: &PrePassed) -> Result<Scored> {
        self.send(&format!("position fen {}", item.fen))?;
        self.send(&format!("go depth {}", self.depth))?;

        let mut pv1: Option<PvInfo> = None;
        let mut pv2: Option<PvInfo> = None;
        let mut line = String::new();

        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .context("read from engine stdout failed")?;
            if n == 0 {
                return Err(anyhow!("engine stdout closed mid-search (fen: {})", item.fen));
            }
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("info ") {
                if let Some((mpv, depth, info)) = parse_info_fields(rest) {
                    if depth == self.depth {
                        match mpv {
                            1 => pv1 = Some(info),
                            2 => pv2 = Some(info),
                            _ => {}
                        }
                    }
                }
            } else if trimmed.starts_with("bestmove") {
                break;
            }
        }

        Ok(Scored {
            id: item.id,
            game_id: item.game_id,
            fen: item.fen.clone(),
            ply: item.ply,
            wdl_cp: item.wdl_cp,
            game_result: item.game_result,
            depth: self.depth,
            pv1,
            pv2,
        })
    }

    /// Kill and respawn the underlying process in place. Called by the pool
    /// after any I/O error (crash, hang, broken pipe).
    pub fn restart(&mut self) -> Result<()> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let fresh = UciWorker::spawn(&self.engine_path, self.hash_mb, self.threads, self.depth)?;
        *self = fresh;
        Ok(())
    }
}

impl Drop for UciWorker {
    fn drop(&mut self) {
        let _ = self.send("quit");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Parse the fields after "info " from a line such as:
///   depth 6 seldepth 9 multipv 1 score cp 34 nodes 12345 nps ... pv e2e4 e7e5 ...
/// Returns None for info lines that aren't a scored PV line.
fn parse_info_fields(rest: &str) -> Option<(u32, u32, PvInfo)> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut depth: Option<u32> = None;
    let mut multipv: Option<u32> = None;
    let mut score_cp: Option<i32> = None;
    let mut score_mate: Option<i32> = None;
    let mut pv: Vec<String> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            "depth" => {
                depth = tokens.get(i + 1)?.parse().ok();
                i += 2;
            }
            "multipv" => {
                multipv = tokens.get(i + 1)?.parse().ok();
                i += 2;
            }
            "score" => match tokens.get(i + 1).copied() {
                Some("cp") => {
                    score_cp = tokens.get(i + 2)?.parse().ok();
                    i += 3;
                }
                Some("mate") => {
                    score_mate = tokens.get(i + 2)?.parse().ok();
                    i += 3;
                }
                _ => i += 1,
            },
            "pv" => {
                pv = tokens[i + 1..].iter().map(|s| s.to_string()).collect();
                break;
            }
            _ => i += 1,
        }
    }

    let depth = depth?;
    let multipv = multipv?;
    if pv.is_empty() {
        return None;
    }
    Some((
        multipv,
        depth,
        PvInfo {
            score_cp,
            score_mate,
            pv,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cp_score_and_pv() {
        let line = "depth 6 seldepth 9 multipv 1 score cp 34 nodes 12345 nps 900000 pv e2e4 e7e5 g1f3";
        let (mpv, depth, info) = parse_info_fields(line).unwrap();
        assert_eq!(mpv, 1);
        assert_eq!(depth, 6);
        assert_eq!(info.score_cp, Some(34));
        assert_eq!(info.pv, vec!["e2e4", "e7e5", "g1f3"]);
    }

    #[test]
    fn parses_mate_score() {
        let line = "depth 6 multipv 2 score mate 3 nodes 500 pv d1h5 g8f6";
        let (mpv, depth, info) = parse_info_fields(line).unwrap();
        assert_eq!(mpv, 2);
        assert_eq!(depth, 6);
        assert_eq!(info.score_mate, Some(3));
    }

    #[test]
    fn ignores_lines_without_pv() {
        let line = "depth 6 currmove e2e4 currmovenumber 1";
        assert!(parse_info_fields(line).is_none());
    }
}