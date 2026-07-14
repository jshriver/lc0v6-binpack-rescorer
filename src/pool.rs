use std::path::PathBuf;
use std::thread;

use crossbeam_channel::{Receiver, Sender};

use crate::types::{PrePassed, Scored};
use crate::uci_worker::UciWorker;

#[derive(Clone)]
pub struct PoolConfig {
    pub engine_path: PathBuf,
    pub num_workers: usize,
    pub depth: u32,
    pub hash_mb: u32,
    pub threads_per_instance: u32,
    pub max_retries: u32,
}

/// Spawns `config.num_workers` OS threads, each owning one long-lived
/// UciWorker process, all pulling from the same crossbeam channel. Blocks
/// until `work_rx` is exhausted and every worker thread has finished.
pub fn run_pool(config: PoolConfig, work_rx: Receiver<PrePassed>, result_tx: Sender<Scored>) {
    let mut handles = Vec::with_capacity(config.num_workers);

    for worker_id in 0..config.num_workers {
        let work_rx = work_rx.clone();
        let result_tx = result_tx.clone();
        let cfg = config.clone();

        let handle = thread::Builder::new()
            .name(format!("uci-worker-{worker_id}"))
            .spawn(move || worker_loop(worker_id, cfg, work_rx, result_tx))
            .expect("failed to spawn worker thread");

        handles.push(handle);
    }

    drop(work_rx);
    drop(result_tx);

    for handle in handles {
        let _ = handle.join();
    }
}

fn worker_loop(
    worker_id: usize,
    cfg: PoolConfig,
    work_rx: Receiver<PrePassed>,
    result_tx: Sender<Scored>,
) {
    let mut worker = match UciWorker::spawn(
        &cfg.engine_path,
        cfg.hash_mb,
        cfg.threads_per_instance,
        cfg.depth,
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[worker {worker_id}] failed to start engine: {e:#}");
            return;
        }
    };

    while let Ok(item) = work_rx.recv() {
        let mut attempt: u32 = 0;
        loop {
            match worker.score(&item) {
                Ok(result) => {
                    if result_tx.send(result).is_err() {
                        return;
                    }
                    break;
                }
                Err(e) => {
                    attempt += 1;
                    eprintln!(
                        "[worker {worker_id}] scoring failed (attempt {attempt}/{}) for '{}': {e:#}",
                        cfg.max_retries + 1,
                        item.fen
                    );
                    if attempt > cfg.max_retries {
                        eprintln!("[worker {worker_id}] giving up on '{}', skipping", item.fen);
                        break;
                    }
                    if let Err(re) = worker.restart() {
                        eprintln!("[worker {worker_id}] restart failed: {re:#}, worker exiting");
                        return;
                    }
                }
            }
        }
    }
}