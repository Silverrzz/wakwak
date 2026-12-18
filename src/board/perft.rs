use crate::board::Board;
use crate::util::Abort;

impl Board {
    #[inline]
    pub fn perft<const BULK: bool>(&self, depth: u8) -> u64 {
        if depth == 0 {
            return 1;
        }

        if BULK && depth == 1 {
            let mut len = 0;
            self.gen_all_moves(|_| {
                len += 1;
                Abort::No
            });
            return len;
        }

        let mut nodes = 0u64;
        self.gen_all_moves(|moves| {
            let mv = moves;
            let mut child = *self;
            child.make_move(mv);

            nodes += child.perft::<BULK>(depth - 1);

            Abort::No
        });

        nodes
    }
}
