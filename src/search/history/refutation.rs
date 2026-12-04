use super::History;
use crate::board::Board;
use crate::common::{Bitboard, Color, Move, MoveFlag, Piece, Square, between};

pub(super) type RefutationHistory =
    [[[(Piece, Option<Move>); Square::COUNT]; Piece::COUNT]; Color::COUNT];

impl History {
    pub fn update_refutation(&mut self, board: &Board, mv: Move, reply: Move) {
        if mv.flag() == MoveFlag::Capture
            && reply.flag() == MoveFlag::Capture
            && mv.dest() == reply.dest()
            && between(reply.src(), reply.dest()).is_nonempty()
        {
            let victim = board.piece_on(mv.dest()).unwrap();
            let slider = board.piece_on(reply.src()).unwrap();
            self.refutation[board.stm()][victim][mv.dest()] = (slider, Some(reply));
        }
    }

    pub fn refutation_blocks(&self, board: &Board, mv: Move, qsearch: bool) -> Bitboard {
        if !qsearch || mv.flag() != MoveFlag::Capture {
            return Bitboard::EMPTY;
        }
        let victim = board.piece_on(mv.dest()).unwrap();
        let (slider, reply) = self.refutation[board.stm()][victim][mv.dest()];
        if let Some(reply) = reply
            && board.colored_pieces(!board.stm(), slider).has(reply.src())
        {
            let blocks = between(reply.src(), mv.dest());
            if blocks.is_disjoint(board.occupied_duckless() ^ mv.src()) {
                return blocks;
            }
        }
        Bitboard::EMPTY
    }
}
