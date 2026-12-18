use crate::board::{Board, CastlingDirection};
use crate::common::{File, Piece, Rank, Square};
use std::fmt::Write;
use std::num::NonZeroU32;

pub const MAX_MOVES: usize = 218;

/// A chess move. Bit Layout:
/// - Bits 0-5: Source Square
/// - Bits 6-11: Target Square
/// - Bits 12-17: Unused
/// - Bits 18-21: Move Flag
/// - Bits 22-31: Unused
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Move(NonZeroU32);

impl Move {
    #[inline]
    pub const fn new(src: Square, dest: Square, flag: MoveFlag) -> Self {
        let mut bits = 0;
        bits |= src as u32;
        bits |= (dest as u32) << 6;
        bits |= (flag as u32) << 18;

        Self(NonZeroU32::new(bits).unwrap())
    }

    /// # Safety
    /// Must only be called with a `bits` value that was previously returned from [`Move::raw()`].
    #[inline]
    pub const unsafe fn from_raw(bits: u32) -> Option<Self> {
        match NonZeroU32::new(bits) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    #[inline]
    pub const fn raw(self) -> NonZeroU32 {
        self.0
    }

    #[inline]
    pub const fn src(self) -> Square {
        Square::index(self.0.get() as usize & 0b111111)
    }

    #[inline]
    pub const fn dest(self) -> Square {
        Square::index((self.0.get() as usize >> 6) & 0b111111)
    }

    #[inline]
    pub const fn flag(self) -> MoveFlag {
        // SAFETY: All moves created using `Move::new()` will have a valid `MoveFlag` bit pattern.

        unsafe { core::mem::transmute((self.0.get() >> 18) as u8) }
    }

    #[inline]
    pub fn display(self, frc: bool) -> String {
        let (src, mut dest) = (self.src(), self.dest());

        if !frc && let Some(dir) = self.flag().castling_dir() {
            dest = Square::new(dir.king_dest(), src.rank());
        }

        let mut out = String::new();
        write!(out, "{}{}", src, dest).unwrap();

        if let Some(promotion) = self.flag().promotion() {
            write!(out, "{}", promotion).unwrap();
        }

        out
    }

    #[inline]
    pub fn parse(board: &Board, str: &str) -> Option<Move> {
        if !matches!(str.len(), 4 | 5) {
            return None;
        }

        let src = str.get(0..2)?.parse::<Square>().ok()?;
        let mut dest = str.get(2..4)?.parse::<Square>().ok()?;

        let promotion = if str.len() == 5 {
            let piece = str.chars().nth(4)?.try_into().ok()?;
            if ![Piece::Knight, Piece::Bishop, Piece::Rook, Piece::Queen].contains(&piece) {
                return None;
            }
            Some(piece)
        } else {
            None
        };

        if promotion.is_some() && board.piece_on(src) != Some(Piece::Pawn) {
            return None;
        }

        let is_capture = board.piece_on(dest).is_some();
        let flag = match board.piece_on(src)? {
            Piece::Pawn => Self::parse_pawn_flag(board, src, dest, promotion, is_capture)?,
            Piece::King => Self::parse_king_flag(board, src, &mut dest, is_capture)?,
            _ => {
                if is_capture {
                    MoveFlag::Capture
                } else {
                    MoveFlag::Normal
                }
            }
        };

        Some(Move::new(src, dest, flag))
    }

    #[inline]
    fn parse_pawn_flag(
        board: &Board,
        src: Square,
        dest: Square,
        promotion: Option<Piece>,
        is_capture: bool,
    ) -> Option<MoveFlag> {
        let stm = board.stm();

        if let Some(promotion) = promotion {
            if is_capture {
                MoveFlag::new_capture_promotion(promotion)
            } else {
                MoveFlag::new_promotion(promotion)
            }
        } else if is_capture {
            Some(MoveFlag::Capture)
        } else if let Some(en_passant) = board.en_passant()
            && dest == Square::new(en_passant.file(), Rank::Sixth.relative_to(stm))
        {
            Some(MoveFlag::EnPassant)
        } else if src.rank() == Rank::Second.relative_to(stm)
            && dest.rank() == Rank::Fourth.relative_to(stm)
        {
            Some(MoveFlag::DoublePush)
        } else {
            Some(MoveFlag::Normal)
        }
    }

    #[inline]
    fn parse_king_flag(
        board: &Board,
        src: Square,
        dest: &mut Square,
        is_capture: bool,
    ) -> Option<MoveFlag> {
        let stm = board.stm();
        let rank = Rank::First.relative_to(stm);

        if is_capture {
            return if board.color_on(*dest) == Some(stm) {
                let rights = board.castling_rights(stm);

                if Some(*dest)
                    == rights
                        .get(CastlingDirection::Short)
                        .map(|f| Square::new(f, rank))
                {
                    Some(MoveFlag::ShortCastling)
                } else if Some(*dest)
                    == rights
                        .get(CastlingDirection::Long)
                        .map(|f| Square::new(f, rank))
                {
                    Some(MoveFlag::LongCastling)
                } else {
                    None
                }
            } else {
                Some(MoveFlag::Capture)
            };
        }

        let castling_src = Square::new(File::E, rank);
        if src == castling_src {
            let rights = board.castling_rights(stm);
            for &dir in &CastlingDirection::ALL {
                let king_dest = Square::new(dir.king_dest(), rank);

                if let Some(rook_src) = rights.get(dir)
                    && *dest == king_dest
                {
                    let rook_src = Square::new(rook_src, rank);
                    *dest = rook_src;
                    return Some(MoveFlag::new_castling(dir));
                }
            }
        }

        Some(MoveFlag::Normal)
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum MoveFlag {
    Normal = 0x0,
    DoublePush = 0x1,
    LongCastling = 0x2,
    ShortCastling = 0x3,
    PromotionQueen = 0x4,
    PromotionRook = 0x5,
    PromotionBishop = 0x6,
    PromotionKnight = 0x7,
    Capture = 0x8,
    EnPassant = 0x9,
    CapturePromotionQueen = 0xC,
    CapturePromotionRook = 0xD,
    CapturePromotionBishop = 0xE,
    CapturePromotionKnight = 0xF,
}

impl MoveFlag {
    #[inline]
    pub const fn new_promotion(piece: Piece) -> Option<MoveFlag> {
        match piece {
            Piece::Knight => Some(MoveFlag::PromotionKnight),
            Piece::Bishop => Some(MoveFlag::PromotionBishop),
            Piece::Rook => Some(MoveFlag::PromotionRook),
            Piece::Queen => Some(MoveFlag::PromotionQueen),
            _ => None,
        }
    }

    #[inline]
    pub const fn new_capture_promotion(piece: Piece) -> Option<MoveFlag> {
        match piece {
            Piece::Knight => Some(MoveFlag::CapturePromotionKnight),
            Piece::Bishop => Some(MoveFlag::CapturePromotionBishop),
            Piece::Rook => Some(MoveFlag::CapturePromotionRook),
            Piece::Queen => Some(MoveFlag::CapturePromotionQueen),
            _ => None,
        }
    }

    #[inline]
    pub const fn new_castling(dir: CastlingDirection) -> MoveFlag {
        match dir {
            CastlingDirection::Long => MoveFlag::LongCastling,
            CastlingDirection::Short => MoveFlag::ShortCastling,
        }
    }

    #[inline]
    pub const fn promotion(self) -> Option<Piece> {
        if !self.is_promotion() {
            return None;
        }

        const LOOKUP: [Piece; 4] = [Piece::Queen, Piece::Rook, Piece::Bishop, Piece::Knight];

        Some(LOOKUP[self as usize & 0x3])
    }

    #[inline]
    pub const fn castling_dir(self) -> Option<CastlingDirection> {
        if !self.is_castling() {
            return None;
        }

        match self {
            MoveFlag::LongCastling => Some(CastlingDirection::Long),
            MoveFlag::ShortCastling => Some(CastlingDirection::Short),
            _ => unreachable!(),
        }
    }

    #[inline]
    pub const fn is_castling(self) -> bool {
        matches!(self, MoveFlag::LongCastling | MoveFlag::ShortCastling)
    }

    #[inline]
    pub const fn is_promotion(self) -> bool {
        (self as u8 & 0x4) != 0
    }

    #[inline]
    pub const fn is_capture_promotion(self) -> bool {
        (self as u8 & 0xC) == 0xC
    }

    #[inline]
    pub const fn is_capture(self) -> bool {
        (self as u8 & 0x8) != 0
    }

    #[inline]
    pub const fn is_noisy(self) -> bool {
        self.is_capture() || self.is_promotion()
    }

    #[inline]
    pub const fn is_quiet(self) -> bool {
        !self.is_noisy()
    }
}

#[cfg(test)]
mod tests {
    use crate::common::{MoveFlag, Piece};

    #[test]
    fn move_flags() {
        let flags = [
            MoveFlag::Normal,
            MoveFlag::DoublePush,
            MoveFlag::LongCastling,
            MoveFlag::ShortCastling,
            MoveFlag::PromotionQueen,
            MoveFlag::PromotionRook,
            MoveFlag::PromotionBishop,
            MoveFlag::PromotionKnight,
            MoveFlag::Capture,
            MoveFlag::EnPassant,
            MoveFlag::CapturePromotionQueen,
            MoveFlag::CapturePromotionRook,
            MoveFlag::CapturePromotionBishop,
            MoveFlag::CapturePromotionKnight,
        ];

        let expected_promo = [
            None,
            None,
            None,
            None,
            Some(Piece::Queen),
            Some(Piece::Rook),
            Some(Piece::Bishop),
            Some(Piece::Knight),
            None,
            None,
            Some(Piece::Queen),
            Some(Piece::Rook),
            Some(Piece::Bishop),
            Some(Piece::Knight),
        ];

        for (&flag, &expected_promo) in flags.iter().zip(expected_promo.iter()) {
            assert_eq!(flag.promotion(), expected_promo);
            assert_eq!(flag.is_promotion(), expected_promo.is_some());
        }

        let expected_capture = [
            false, false, false, false, false, false, false, false, true, true, true, true, true,
            true,
        ];

        for (&flag, &expected_capture) in flags.iter().zip(expected_capture.iter()) {
            assert_eq!(flag.is_capture(), expected_capture);
        }
    }
}
