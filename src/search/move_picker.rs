use crate::board::{Board, MoveFilter, Noisy, Quiet};
use crate::common::{Bitboard, DuckMoves, Move, MoveFlag, Piece};
use crate::position::Position;
use crate::search::cont::ContIndices;
use crate::search::{History, MAX_PLY, Params, ThreadData};
use crate::util::Abort;
use std::cmp::Reverse;

const MAX_MOVE_STACK_PLY: usize = 2 * MAX_PLY;

pub struct ScoredMove(Move, i32);

pub struct MoveStack {
    stack: Vec<ScoredMove>,
    start: [usize; MAX_MOVE_STACK_PLY + 1],
    ply: usize,
}

impl MoveStack {
    #[inline]
    pub fn push_ply(&mut self) {
        debug_assert!(
            self.ply < MAX_MOVE_STACK_PLY,
            "MoveStack::push(): Move stack capacity exceeded"
        );

        // self.stack.truncate(self.start[self.ply]);

        self.start[self.ply + 1] = self.start[self.ply];
        self.ply += 1;
    }

    #[inline]
    pub fn add_moves<F: MoveFilter>(
        &mut self,
        board: &Board,
        neutral_ducks: Bitboard,
        prune_neutral_ducks: bool,
        history: &History,
        mut score: impl FnMut(DuckMoves, &mut Vec<ScoredMove>),
    ) -> usize {
        let start = self.start[self.ply - 1];
        let old_len = self.stack.len();

        board.gen_moves::<F, _>(|mut moves| {
            if prune_neutral_ducks
                && let Some(duck) = (moves.duck & neutral_ducks).iter().max_by_key(|&duck| {
                    history.duck(board, Move::new(moves.src, moves.dest, duck, moves.flag))
                })
            {
                moves.duck &= !neutral_ducks | duck;
            }
            if moves.is_nonempty() {
                score(moves, &mut self.stack);
            }
            Abort::No
        });

        self.start[self.ply] = self.stack.len();
        old_len - start
    }

    #[inline]
    pub fn pop_ply(&mut self) {
        debug_assert!(self.ply > 0, "MoveStack::pop(): Empty stack");

        self.ply -= 1;
        self.stack.truncate(self.start[self.ply]);
    }

    #[inline]
    pub fn reset(&mut self) {
        self.stack.clear();
        self.ply = 0;
    }

    #[inline]
    pub fn get(&self) -> &[ScoredMove] {
        debug_assert!(self.ply > 0, "MoveStack::get(): Empty stack");

        &self.stack[self.start[self.ply - 1]..]
    }

    #[inline]
    pub fn get_mut(&mut self) -> &mut [ScoredMove] {
        debug_assert!(self.ply > 0, "MoveStack::get_mut(): Empty stack");

        &mut self.stack[self.start[self.ply - 1]..]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.get().len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.get().is_empty()
    }
}

impl Default for MoveStack {
    #[inline]
    fn default() -> Self {
        Self {
            stack: Vec::new(),
            start: [0; MAX_MOVE_STACK_PLY + 1],
            ply: 0,
        }
    }
}

#[inline]
fn mvv(board: &Board, mv: Move) -> i32 {
    let victim = if mv.flag() == MoveFlag::EnPassant {
        Params::mvv_value(Piece::Pawn)
    } else if mv.flag().is_capture() {
        Params::mvv_value(board.piece_on(mv.dest()).unwrap())
    } else {
        0
    };
    let promotion = mv
        .flag()
        .promotion()
        .map_or(0, |p| Params::mvv_value(p) - Params::mvv_value(Piece::Pawn));

    victim + promotion
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    TTMove,
    GenerateNoisies,
    YieldGoodNoisies,
    GenerateQuiets,
    YieldQuiets,
    YieldBadNoisies,
    Finished,
}

pub struct MovePicker {
    stage: Stage,
    tt_move: Option<Move>,
    see_threshold: i32,
    skip_quiets: bool,
    skip_bad_noisies: bool,
    threats: Bitboard,
    neutral_ducks: Bitboard,
    prune_quiet_neutrals: bool,
    prune_noisy_neutrals: bool,
    bad_noisy_count: usize,
    sort_start: usize,
    sorted_end: usize,
    cursor: usize,
}

impl MovePicker {
    #[inline]
    pub fn new(
        tt_move: Option<Move>,
        see_threshold: i32,
        threats: Bitboard,
        neutral_ducks: Bitboard,
        prune_quiet_neutrals: bool,
        prune_noisy_neutrals: bool,
    ) -> Self {
        Self {
            stage: Stage::TTMove,
            tt_move,
            see_threshold,
            skip_quiets: false,
            skip_bad_noisies: false,
            threats,
            neutral_ducks,
            prune_quiet_neutrals,
            prune_noisy_neutrals,
            bad_noisy_count: 0,
            sort_start: 0,
            sorted_end: 0,
            cursor: 0,
        }
    }

    #[inline]
    pub fn stage(&self) -> Stage {
        self.stage
    }

    #[inline]
    pub fn skip_quiets(&mut self) {
        self.skip_quiets = true;
    }

    #[inline]
    pub fn skip_bad_noisies(&mut self) {
        self.skip_bad_noisies = true;
    }

    pub fn next(
        &mut self,
        pos: &Position,
        thread: &mut ThreadData,
        indices: ContIndices,
    ) -> Option<Move> {
        let board = pos.board();
        if self.stage == Stage::TTMove {
            self.stage = Stage::GenerateNoisies;
            if let Some(mv) = self.tt_move
                && board.is_legal(mv)
            {
                return Some(mv);
            }
        }

        if self.stage == Stage::GenerateNoisies {
            thread.move_stack.add_moves::<Noisy>(
                board,
                self.neutral_ducks,
                self.prune_noisy_neutrals,
                &thread.history,
                |moves, stack| self.score_noisies(board, &thread.history, moves, stack),
            );
            self.stage = Stage::YieldGoodNoisies;
        }

        if self.stage == Stage::YieldGoodNoisies {
            if let Some(mv) = self.yield_good_noisy(board, thread) {
                return Some(mv);
            }

            self.stage = Stage::GenerateQuiets;
        }

        if self.stage == Stage::GenerateQuiets {
            if self.skip_quiets {
                self.stage = Stage::YieldBadNoisies;
                self.sorted_end = self.bad_noisy_count;
                self.cursor = 0;
            } else {
                let start = thread.move_stack.add_moves::<Quiet>(
                    board,
                    self.neutral_ducks,
                    self.prune_quiet_neutrals,
                    &thread.history,
                    |moves, stack| self.score_quiets(board, &thread.history, indices, moves, stack),
                );
                self.stage = Stage::YieldQuiets;
                self.sort_start = start;
                self.sorted_end = start;
            }
        }

        if self.stage == Stage::YieldQuiets {
            if !self.skip_quiets
                && let Some(mv) = self.yield_until(thread, thread.move_stack.len())
            {
                return Some(mv);
            }

            self.stage = Stage::YieldBadNoisies;
            self.sorted_end = self.bad_noisy_count;
            self.cursor = 0;
        }

        if self.stage == Stage::YieldBadNoisies {
            if !self.skip_bad_noisies
                && let Some(mv) = self.yield_until(thread, self.bad_noisy_count)
            {
                return Some(mv);
            }

            self.stage = Stage::Finished;
        }

        None
    }

    #[inline]
    fn yield_good_noisy(&mut self, board: &Board, thread: &mut ThreadData) -> Option<Move> {
        let moves = thread.move_stack.get_mut();

        while self.cursor < moves.len() {
            self.sort_next(moves, moves.len());
            let mv = moves[self.cursor].0;
            self.cursor += 1;

            // Don't yield the TT move a second time
            if self.tt_move == Some(mv) {
                continue;
            }

            if board.cmp_see(mv, self.see_threshold) {
                return Some(mv);
            }

            moves.swap(self.bad_noisy_count, self.cursor - 1);
            self.bad_noisy_count += 1;
        }

        None
    }

    #[inline]
    fn yield_until(&mut self, thread: &mut ThreadData, index: usize) -> Option<Move> {
        let moves = thread.move_stack.get_mut();

        while self.cursor < index {
            self.sort_next(moves, index);
            let mv = moves[self.cursor].0;
            self.cursor += 1;

            // Don't yield the TT move a second time
            if self.tt_move != Some(mv) {
                return Some(mv);
            }
        }

        None
    }

    #[inline]
    fn sort_next(&mut self, moves: &mut [ScoredMove], end: usize) {
        if self.cursor == self.sorted_end {
            let batch = (self.cursor - self.sort_start)
                .max(64)
                .min(end - self.cursor);
            let remaining = &mut moves[self.cursor..end];
            if batch < remaining.len() {
                remaining.select_nth_unstable_by_key(batch, |m| Reverse(m.1));
            }
            remaining[..batch].sort_unstable_by_key(|m| Reverse(m.1));
            self.sorted_end = self.cursor + batch;
        }
    }

    #[inline]
    fn score_noisies(
        &self,
        board: &Board,
        history: &History,
        moves: DuckMoves,
        stack: &mut Vec<ScoredMove>,
    ) {
        let mv = Move::new(moves.src, moves.dest, moves.duck.next(), moves.flag);
        let piece_score =
            mvv(board, mv) * 8 + history.noisy(board, mv) * Params::noisy_mp_noisy_scale() / 1024;

        let start = stack.len();
        let mut top = i32::MIN;
        stack.extend(moves.iter().map(|mv| {
            if self.tt_move == Some(mv) {
                return ScoredMove(mv, 0);
            }

            let score =
                piece_score + history.duck(board, mv) * Params::noisy_mp_duck_scale() / 1024;
            top = top.max(score);
            ScoredMove(mv, score)
        }));

        if self.skip_bad_noisies && moves.len() > 1 && moves.dest != board.king(!board.stm()) {
            let mut child = *board;
            child.make_move(mv);
            let checking = moves.duck & !child.king_capture_blocks(child.stm());
            if checking.is_empty() {
                return;
            }
            let preferred = checking & child.king_capture_blocks(board.stm());
            if preferred.is_empty()
                || preferred == moves.duck
                || self
                    .tt_move
                    .is_some_and(|tt| moves.has(tt) && preferred.has(tt.duck()))
            {
                return;
            }
            if let Some(best) = stack[start..]
                .iter_mut()
                .filter(|m| preferred.has(m.0.duck()))
                .max_by_key(|m| m.1)
            {
                best.1 = top + 1;
            }
        }
    }

    #[inline]
    fn score_quiets(
        &self,
        board: &Board,
        history: &History,
        indices: ContIndices,
        moves: DuckMoves,
        stack: &mut Vec<ScoredMove>,
    ) {
        let mv = Move::new(moves.src, moves.dest, moves.duck.next(), moves.flag);
        let piece_score = Params::quiet_mp_piece_history(history, board, self.threats, indices, mv);

        stack.extend(moves.iter().map(|mv| {
            if self.tt_move == Some(mv) {
                return ScoredMove(mv, 0);
            }
            let is_neutral = self.neutral_ducks.has(mv.duck());

            let score = (piece_score
                + history.duck(board, mv) * Params::quiet_mp_duck_scale()
                + history.quiet_duck(board, mv) * Params::quiet_mp_quiet_duck_scale())
                / 1024
                - Params::mp_quiet_neutral_malus() * is_neutral as i32;
            ScoredMove(mv, score)
        }));
    }
}
