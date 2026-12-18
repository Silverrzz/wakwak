use crate::abort_if;
use crate::board::{Board, CastlingDirection, bishop_attacks, rook_attacks};
use crate::common::{
    Bitboard, Move, MoveFlag, North, NorthEast, NorthWest, Piece, Rank, South, SouthEast,
    SouthWest, Square, between, king_attacks, knight_attacks,
};
use crate::util::Abort;

pub trait MoveFilter {
    const NOISY: bool;
    const QUIET: bool;
}

pub struct All;
pub struct Noisy;
pub struct Quiet;

impl MoveFilter for All {
    const NOISY: bool = true;
    const QUIET: bool = true;
}

impl MoveFilter for Noisy {
    const NOISY: bool = true;
    const QUIET: bool = false;
}

impl MoveFilter for Quiet {
    const NOISY: bool = false;
    const QUIET: bool = true;
}

impl Board {
    pub fn gen_all_moves<V: FnMut(Move) -> Abort>(&self, visitor: V) -> Abort {
        self.gen_moves::<All, _>(visitor)
    }

    #[inline]
    pub fn gen_moves<F: MoveFilter, V: FnMut(Move) -> Abort>(&self, mut visitor: V) -> Abort {
        let king = self.king(self.stm);
        let mut candidates = 0;
        let mut safety = None;
        let mut legal_visitor = |mv: Move| {
            // Captures and early-exit visitors rarely amortise a pin scan.
            let needs_check = if !F::QUIET || candidates == 0 {
                true
            } else {
                let (in_check, pinned) = *safety.get_or_insert_with(|| {
                    let ours = self.colors(self.stm);
                    let occupied = self.occupied() & !ours;
                    let pinners = (bishop_attacks(occupied, king, self.slider_tag)
                        & self.colored_diag_sliders(!self.stm))
                        | (rook_attacks(occupied, king, self.slider_tag)
                            & self.colored_orth_sliders(!self.stm));
                    let mut pinned = Bitboard::EMPTY;
                    for pinner in pinners {
                        let blockers = between(king, pinner) & ours;
                        if blockers.popcnt() == 1 {
                            pinned |= blockers;
                        }
                    }
                    (self.in_check(), pinned)
                });
                in_check
                    || mv.src() == king
                    || pinned.has(mv.src())
                    || mv.flag() == MoveFlag::EnPassant
            };
            candidates += 1;
            if !needs_check || self.legal_after(mv) {
                visitor(mv)
            } else {
                Abort::No
            }
        };
        let visitor = &mut legal_visitor;
        let valid_dest = self.valid_dest::<F>();

        abort_if!(self.gen_pawn_moves::<F, _>(visitor));
        abort_if!(self.gen_knight_moves(valid_dest, visitor));
        abort_if!(self.gen_slider_moves(valid_dest, visitor));
        abort_if!(self.gen_king_moves::<F, _>(valid_dest, visitor));

        Abort::No
    }

    #[inline]
    fn valid_dest<F: MoveFilter>(&self) -> Bitboard {
        if F::NOISY && F::QUIET {
            !self.colors(self.stm) & !self.colored_pieces(!self.stm, Piece::King)
        } else if F::NOISY {
            self.colors(!self.stm) & !self.pieces(Piece::King)
        } else {
            !self.occupied()
        }
    }

    #[inline]
    pub fn any_moves<V: FnMut(Move) -> bool>(&self, mut visitor: V) -> bool {
        self.gen_all_moves(|moves| {
            if visitor(moves) {
                Abort::Yes
            } else {
                Abort::No
            }
        }) == Abort::Yes
    }

    #[inline]
    fn gen_pawn_moves<F: MoveFilter, V: FnMut(Move) -> Abort>(&self, visitor: &mut V) -> Abort {
        let empty = !self.occupied();
        let pawns = self.colored_pieces(self.stm, Piece::Pawn);
        let promo_rank = Rank::Eighth.relative_to(self.stm);

        let push_mask = if F::NOISY && F::QUIET {
            Bitboard::FULL
        } else if F::NOISY {
            promo_rank.bitboard() // Only promos
        } else {
            !promo_rank.bitboard() // Only non-promos
        };

        //Pawn Pushes
        for dest in empty & pawns.shift::<North>(self.stm.signum()) & push_mask {
            let src = dest.offset_dir::<South>(self.stm.signum() as isize);

            if dest.rank() == promo_rank {
                //Push Promotions
                for &flag in &[
                    MoveFlag::PromotionQueen,
                    MoveFlag::PromotionRook,
                    MoveFlag::PromotionBishop,
                    MoveFlag::PromotionKnight,
                ] {
                    abort_if!(visitor(Move::new(src, dest, flag)));
                }
            } else {
                abort_if!(visitor(Move::new(src, dest, MoveFlag::Normal)));
            }
        }

        //Pawn Double Pushes
        if F::QUIET {
            let start_rank = Rank::Second.relative_to(self.stm);
            let first_step = empty & (pawns & start_rank).shift::<North>(self.stm.signum());
            let second_step = empty & first_step.shift::<North>(self.stm.signum());

            //Pawn Double Pushes
            for dest in second_step {
                let src = dest.offset_dir::<South>(2 * self.stm.signum() as isize);
                abort_if!(visitor(Move::new(src, dest, MoveFlag::DoublePush)));
            }
        }

        if F::NOISY {
            //Pawn Captures Left
            let their_pieces = self.colors(!self.stm) & !self.pieces(Piece::King);
            for dest in their_pieces & pawns.shift::<NorthWest>(self.stm.signum()) {
                let src = dest.offset_dir::<SouthEast>(self.stm.signum() as isize);

                if dest.rank() == promo_rank {
                    //Capture Promotions
                    for &flag in &[
                        MoveFlag::CapturePromotionQueen,
                        MoveFlag::CapturePromotionRook,
                        MoveFlag::CapturePromotionBishop,
                        MoveFlag::CapturePromotionKnight,
                    ] {
                        abort_if!(visitor(Move::new(src, dest, flag)));
                    }
                } else {
                    abort_if!(visitor(Move::new(src, dest, MoveFlag::Capture)));
                }
            }

            //Pawn Captures Right
            for dest in their_pieces & pawns.shift::<NorthEast>(self.stm.signum()) {
                let src = dest.offset_dir::<SouthWest>(self.stm.signum() as isize);

                if dest.rank() == promo_rank {
                    //Capture Promotions
                    for &flag in &[
                        MoveFlag::CapturePromotionQueen,
                        MoveFlag::CapturePromotionRook,
                        MoveFlag::CapturePromotionBishop,
                        MoveFlag::CapturePromotionKnight,
                    ] {
                        abort_if!(visitor(Move::new(src, dest, flag)));
                    }
                } else {
                    abort_if!(visitor(Move::new(src, dest, MoveFlag::Capture)));
                }
            }

            //En Passant
            if let Some(en_passant) = self.en_passant() {
                let file = en_passant.file();
                let dest = Square::new(file, Rank::Sixth.relative_to(self.stm));

                // `calc_en_passant` already calculated all the legal en pheasants
                for src in en_passant.attackers(self.stm) {
                    abort_if!(visitor(Move::new(src, dest, MoveFlag::EnPassant)));
                }
            }
        }

        Abort::No
    }

    #[inline]
    pub fn gen_knight_moves<V: FnMut(Move) -> Abort>(
        &self,
        valid_dest: Bitboard,
        visitor: &mut V,
    ) -> Abort {
        let knights = self.colored_pieces(self.stm, Piece::Knight);

        for src in knights {
            for dest in valid_dest & knight_attacks(src) {
                let flag = if self.piece_on(dest).is_some() {
                    MoveFlag::Capture
                } else {
                    MoveFlag::Normal
                };

                abort_if!(visitor(Move::new(src, dest, flag)));
            }
        }

        Abort::No
    }

    #[inline]
    pub fn gen_slider_moves<V: FnMut(Move) -> Abort>(
        &self,
        valid_dest: Bitboard,
        visitor: &mut V,
    ) -> Abort {
        let blockers = self.occupied();
        let diag = self.colored_diag_sliders(self.stm);
        let orth = self.colored_orth_sliders(self.stm);

        for src in diag {
            for dest in valid_dest & bishop_attacks(blockers, src, self.slider_tag) {
                let flag = if self.piece_on(dest).is_some() {
                    MoveFlag::Capture
                } else {
                    MoveFlag::Normal
                };

                abort_if!(visitor(Move::new(src, dest, flag)));
            }
        }

        for src in orth {
            for dest in valid_dest & rook_attacks(blockers, src, self.slider_tag) {
                let flag = if self.piece_on(dest).is_some() {
                    MoveFlag::Capture
                } else {
                    MoveFlag::Normal
                };

                abort_if!(visitor(Move::new(src, dest, flag)));
            }
        }

        Abort::No
    }

    #[inline]
    pub fn gen_king_moves<F: MoveFilter, V: FnMut(Move) -> Abort>(
        &self,
        valid_dest: Bitboard,
        visitor: &mut V,
    ) -> Abort {
        let king = self.king(self.stm);

        for dest in valid_dest & king_attacks(king) {
            let flag = if self.piece_on(dest).is_some() {
                MoveFlag::Capture
            } else {
                MoveFlag::Normal
            };

            abort_if!(visitor(Move::new(king, dest, flag)));
        }

        // Castling
        if F::QUIET {
            let rank = Rank::First.relative_to(self.stm);
            for &dir in &CastlingDirection::ALL {
                if let Some(file) = self.castling_rights(self.stm).get(dir) {
                    let king_dest = Square::new(dir.king_dest(), rank);
                    let rook_dest = Square::new(dir.rook_dest(), rank);
                    let rook_src = Square::new(file, rank);

                    let must_be_empty = between(king, king_dest)
                        | between(rook_src, rook_dest)
                        | king_dest
                        | rook_dest;
                    let blockers = self.occupied() ^ king ^ rook_src;

                    if (blockers & must_be_empty).is_empty() {
                        let flag = MoveFlag::new_castling(dir);

                        abort_if!(visitor(Move::new(king, rook_src, flag)));
                    }
                }
            }
        }

        Abort::No
    }
}

#[cfg(test)]
mod tests {
    use crate::board::Board;

    #[test]
    fn standard_perft() {
        for (fen, expected) in [
            (
                "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
                [20, 400, 8902],
            ),
            (
                "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
                [48, 2039, 97862],
            ),
            ("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1", [14, 191, 2812]),
        ] {
            let board = Board::from_fen(fen).unwrap();
            for (depth, nodes) in expected.into_iter().enumerate() {
                assert_eq!(board.perft::<true>(depth as u8 + 1), nodes, "{fen}");
                assert_eq!(board.perft::<false>(depth as u8 + 1), nodes, "{fen}");
            }
        }
    }
}
