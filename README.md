# lc0v6-binpack-rescorer config guide

Generate a starter config with:
```
lc0v6-binpack-rescorer --init-config config.json
```
Then edit the three paths at the top and run:
```
lc0v6-binpack-rescorer --config config.json
```
It reads every `*.<input_extension>` file in `input_dir`, and writes one
filtered output file per input to `output_dir`, same base filename with
`output_suffix` added (default: `game001.jsonl` -> `game001-v2.jsonl`).

---

## Paths

- **engine_path** -- path to a Stockfish binary. Any current, unmodified
  release works; no custom fork or commands needed.
- **input_dir** / **output_dir** -- self-explanatory. `output_dir` is
  created for you if it doesn't exist.
- **input_extension** -- `binpack`. Reads/writes real Stockfish binpack
  files via the `sfbinpack` crate (same one your `binpack.rs` converter
  uses). `entry.score` maps to `wdl_cp` and `entry.result` maps to
  `game_result` on read; the rescored pv1 move/score get written back as
  `entry.mv`/`entry.score` on write, `game_result` passed through
  unchanged. One thing worth knowing: the fullmove-number digit inside a
  round-tripped FEN gets recomputed from `ply` (`fullmove = ply/2 + 1`)
  rather than preserved -- harmless for search/eval, just don't expect it
  to match byte-for-byte with the original.
- **output_suffix** -- appended to the filename stem, e.g. `-v2`.

## Performance knobs

- **depth** -- fixed search depth for the rescore, MultiPV 2. v6 (the
  historical Stockfish training recipe this is based on) used depth 6.
  You're not fork-constrained the way the original pipeline was, so you can
  go deeper -- just know that deeper search means the pv1/pv2 score gap
  used by `one_good_move_filter` below gets less noisy, so if you increase
  depth a lot, the thresholds below can probably be tightened later.
- **workers** -- how many Stockfish processes run in parallel. Defaults to
  your machine's core count. Each worker uses 1 search thread internally
  (parallelism comes from process count, not from Stockfish's own
  multi-threaded search), so this number maps directly to CPU usage.
- **hash_mb** -- transposition table size *per worker process*, not total.
  32MB is plenty for a fixed shallow-ish depth search; raise it if you push
  depth much higher and see hash-full warnings.
- **early_ply_skip** -- positions with `ply <= early_ply_skip` are dropped
  before scoring (opening theory is low-information for training).
  **Check this against your actual historical v6 script's value** -- 16
  here is a reasonable placeholder, not a confirmed number.

## wdl_prefilter

A cheap, coarse pre-check that runs *before* the expensive Stockfish
rescore, using the `wdl_cp` value your lc0 converter already computed
(syzygy-corrected, calibrated to current Stockfish's win-rate curve).

- **decided_cp_threshold** -- if `|wdl_cp|` is at or above this, the
  position is skipped entirely -- it's already so lopsided that spending a
  depth-N MultiPV-2 search on it is unlikely to change anything useful.
  Deliberately set well above where the filter below would ever engage
  (1200 vs. its highest threshold of 200) so this never second-guesses the
  real filtering decision -- it's purely a compute saver.

## one_good_move_filter

This is the actual v6 filter logic: for each position, Stockfish reports
its best move (**pv1**) and second-best move (**pv2**) at the target depth,
each with a score in centipawns (cp; 100cp ≈ "one pawn's worth of
advantage"). The filter throws out positions where there's basically only
one reasonable move to play -- i.e. a big evaluation cliff between pv1 and
pv2 -- because those are dominated by tactics, not by "how good is this
position", which is what the NNUE positional evaluator is actually trying
to learn. A position where pv1 and pv2 are close in value is *kept*, since
that's a genuine judgment call between comparable moves -- exactly what you
want the net to learn from.

Three thresholds, all in centipawns, all from the original v6 recipe:

- **equal_threshold_cp** (default 100) -- "this score is basically neutral".
  Used as the boundary for "pv1 barely matters" or "pv2 doesn't lose much".
- **decisive_threshold_cp** (default 150) -- "this score is a real
  advantage". Used as the boundary for "pv1 already wins" or "pv2 already
  swings the eval hard".
- **swing_threshold_cp** (default 200) -- when pv1 and pv2 favor *different*
  sides (one says White's better, the other says Black's better) but
  neither individually clears `decisive_threshold_cp`, this is the raw gap
  between them that still counts as "too big a swing to be a real choice".

Concretely, a position gets filtered out if any of these hold:
- `|pv1_score| < equal_threshold_cp` and `|pv2_score| > decisive_threshold_cp`
  (best move is roughly even, second-best clearly loses)
- `|pv1_score| > decisive_threshold_cp` and `|pv2_score| < equal_threshold_cp`
  (best move already winning, second-best only equalizes)
- pv1 and pv2 disagree on who's better, and either both exceed
  `decisive_threshold_cp` in magnitude, or their gap exceeds
  `swing_threshold_cp`

These three defaults are the historical, net-tested v6 values -- not
something we derived from first principles. If you want to experiment
(e.g. converting to win-probability space instead of raw cp, or making the
thresholds depth-dependent), change one thing at a time and A/B a trained
net against this default config as your control, rather than guessing at
better numbers.