use std::fs::OpenOptions;
use std::io::BufWriter;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use sfbinpack::{
    chess::{
        color::Color,
        coords::Square,
        piece::Piece,
        piecetype::PieceType,
        position::Position,
        r#move::{Move, MoveType},
    },
    CompressedTrainingDataEntryReader, CompressedTrainingDataEntryWriter, TrainingDataEntry,
};

use crate::types::{InputRow, OutputRow};

/// ---------------------------------------------------------------------
/// BINPACK SEAM: this file is the only place that knows how records are
/// stored on disk. Nothing in prepass.rs, wdl_prefilter.rs, uci_worker.rs,
/// pool.rs, onegoodmove.rs, or pipeline.rs needs to change if this format
/// ever changes again -- they only ever see InputRow / PrePassed / Scored /
/// OutputRow, never sfbinpack types directly.
///
/// Field mapping, matching your binpack.rs module docs:
///   InputRow.fen         <- entry.pos.fen()
///   InputRow.ply          <- entry.ply            (game-relative, resets per game)
///   InputRow.wdl_cp       <- entry.score           (already q_to_cp, syzygy-aware)
///   InputRow.game_result  <- entry.result          (already syzygy-corrected)
///
/// One thing worth knowing (found by round-tripping against a real
/// sfbinpack read/write cycle while building this): the fullmove-number
/// field inside `entry.pos.fen()` is *recomputed from `ply`*
/// (`fullmove = ply/2 + 1`) on read, not preserved from whatever fullmove
/// number the position originally had. That's harmless for us -- Stockfish
/// doesn't care about the fullmove counter for search/eval correctness --
/// but it's why you shouldn't expect the fullmove digit in a round-tripped
/// FEN to match byte-for-byte with what went in originally.
/// ---------------------------------------------------------------------

pub fn read_input_file(path: &Path) -> Result<Vec<InputRow>> {
    let file = OpenOptions::new()
        .read(true)
        .open(path)
        .with_context(|| format!("opening {:?}", path))?;
    let mut reader = CompressedTrainingDataEntryReader::new(file)
        .map_err(|e| anyhow!("opening binpack reader for {:?}: {e}", path))?;

    let mut rows = Vec::new();
    while reader.has_next() {
        let entry = reader.next();
        let fen = entry
            .pos
            .fen()
            .map_err(|e| anyhow!("decoding position in {:?}: {e:?}", path))?;
        rows.push(InputRow {
            fen,
            ply: entry.ply as i32,
            wdl_cp: Some(entry.score),
            game_result: entry.result as f32,
        });
    }
    Ok(rows)
}

pub fn write_output_file(path: &Path, rows: &[OutputRow]) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("creating {:?}", path))?;
    let mut writer = CompressedTrainingDataEntryWriter::new(BufWriter::new(file))
        .map_err(|e| anyhow!("opening binpack writer for {:?}: {e}", path))?;

    for row in rows {
        let pos = Position::from_fen(&row.fen)
            .map_err(|e| anyhow!("parsing fen '{}' for {:?}: {e:?}", row.fen, path))?;
        let mv = uci_to_move(&row.r#move, &pos)
            .with_context(|| format!("parsing move '{}' for fen '{}'", row.r#move, row.fen))?;
        let entry = TrainingDataEntry {
            pos,
            mv,
            score: row.score.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            ply: row.ply.max(0) as u16,
            result: row.game_result.round() as i16,
        };
        writer
            .write_entry(&entry)
            .map_err(|e| anyhow!("writing entry to {:?}: {e}", path))?;
    }
    writer.flush_and_end();
    Ok(())
}

/// UCI string -> sfbinpack Move, for the *rescored* best move coming back
/// from Stockfish. This only needs to handle moves that are legal from a
/// real, standard-chess FEN (which is all Stockfish will ever hand back) --
/// unlike binpack.rs's parse_uci_move, there's no FRC/lc0-policy-index
/// ambiguity to guard against here, so this is the same classification
/// logic with that guard removed. Uses `Move::new` directly (not the
/// `Move::normal` / `Move::promotion` / etc. sugar some sfbinpack versions
/// add) since that constructor is guaranteed present on every version.
fn uci_to_move(uci: &str, pos: &Position) -> Result<Move> {
    if uci.len() < 4 || uci.len() > 5 {
        return Err(anyhow!("bad UCI move length: {uci}"));
    }
    let from = Square::from_string(&uci[0..2])
        .ok_or_else(|| anyhow!("bad from-square in move: {uci}"))?;
    let to = Square::from_string(&uci[2..4])
        .ok_or_else(|| anyhow!("bad to-square in move: {uci}"))?;

    // Promotion (5-char UCI, e.g. e7e8q).
    if uci.len() == 5 {
        let color = pos.side_to_move();
        let pt = match uci.as_bytes()[4] {
            b'q' => PieceType::Queen,
            b'r' => PieceType::Rook,
            b'b' => PieceType::Bishop,
            b'n' => PieceType::Knight,
            c => return Err(anyhow!("bad promotion piece '{}' in move: {uci}", c as char)),
        };
        return Ok(Move::new(from, to, MoveType::Promotion, Piece::new(pt, color)));
    }

    let moving_piece = pos.piece_at(from);

    // Castling: king moving more than one file. Encoded as king-captures-
    // own-rook, same convention as binpack.rs.
    if moving_piece.piece_type() == PieceType::King {
        let file_diff = (to.index() & 7) as i32 - (from.index() & 7) as i32;
        if file_diff.abs() > 1 {
            let kingside = file_diff > 0;
            let rook_sq = match (kingside, pos.side_to_move()) {
                (true, Color::White) => Square::from_string("h1"),
                (true, Color::Black) => Square::from_string("h8"),
                (false, Color::White) => Square::from_string("a1"),
                (false, Color::Black) => Square::from_string("a8"),
            }
            .ok_or_else(|| anyhow!("internal error deriving rook square for castle: {uci}"))?;
            return Ok(Move::new(from, rook_sq, MoveType::Castle, Piece::none()));
        }
    }

    // En passant: pawn moving diagonally onto an empty square.
    if moving_piece.piece_type() == PieceType::Pawn {
        let from_file = (from.index() & 7) as i32;
        let to_file = (to.index() & 7) as i32;
        if from_file != to_file && pos.piece_at(to) == Piece::none() {
            return Ok(Move::new(from, to, MoveType::EnPassant, Piece::none()));
        }
    }

    Ok(Move::new(from, to, MoveType::Normal, Piece::none()))
}

/// Lists input files directly inside `dir` (non-recursive) whose extension
/// matches `extension` (compared without a leading dot, case-insensitive).
/// Sorted by filename for deterministic, reproducible runs.
pub fn list_input_files(dir: &Path, extension: &str) -> Result<Vec<std::path::PathBuf>> {
    let wanted = extension.trim_start_matches('.').to_ascii_lowercase();
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading directory {:?}", dir))? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext_matches = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase() == wanted)
            .unwrap_or(false);
        if ext_matches {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// filename.ext -> filename{suffix}.ext (e.g. "games.binpack" -> "games-v2.binpack")
pub fn output_path_for(input_path: &Path, output_dir: &Path, suffix: &str) -> std::path::PathBuf {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = input_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("out");
    output_dir.join(format!("{stem}{suffix}.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_v2_output_filename() {
        let out = output_path_for(
            Path::new("/data/in/game001.binpack"),
            Path::new("/data/out"),
            "-v2",
        );
        assert_eq!(out, Path::new("/data/out/game001-v2.binpack"));
    }
}