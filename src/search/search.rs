use crate::common::{Bitboard, Move, Piece, Square, between};
use crate::engine::EngineOptions;
use crate::position::Position;
use crate::score::Score;
use crate::search::strength::Strength;
use crate::search::{
    Bound, ContCorrIndices, ContIndices, MAX_DEPTH, MAX_PLY, MovePicker, Params,
    PrincipalVariation, SearchInfo, SharedData, Stage, ThreadData,
};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct SearchStack {
    pv: PrincipalVariation,
    qsearch_cutoff: bool,
    raw_eval: Option<Score>,
    static_eval: Option<Score>,
    skip_move: Option<Move>,
    reduction: i32,
    mv: Option<Move>,
}

pub fn iterative_deepening(
    mut pos: Position,
    thread: &mut ThreadData,
    shared: &SharedData,
    options: EngineOptions,
    info: SearchInfo,
) {
    let collect = info == SearchInfo::Collect;
    let info = if collect { SearchInfo::None } else { info };
    let mut depth = 1;
    let mut strength =
        (options.strength < 20 && thread.id == 0).then(|| Strength::new(options.strength));

    // Time management stuff
    let mut duck_stability = 0;
    let mut move_stability = 0;
    let mut best_move = None;
    let mut prev_move = None;

    'id: loop {
        if let Some(strength) = &strength {
            thread.multipv = strength.multipv(options.multipv, thread.root_moves.len());
        }
        for root_move in thread.root_moves.iter_mut() {
            root_move.previous_score = root_move.score;
        }

        thread.root_depth = depth as usize;
        thread.pv_idx = 0;

        while thread.pv_idx < thread.multipv {
            let root_move = &thread.root_moves[thread.pv_idx];

            let mut delta = Params::asp_delta();
            let mut alpha = -Score::INFINITE;
            let mut beta = Score::INFINITE;

            if depth >= 4 {
                let score = root_move.window_score;
                alpha = (score - delta).max(-Score::INFINITE);
                beta = (score + delta).min(Score::INFINITE);
            }

            'asp: loop {
                for root_move in &mut thread.root_moves[thread.pv_idx..] {
                    root_move.score = -Score::INFINITE;
                }
                thread.sel_depth = 0;
                thread.nmr_ply = None;
                let score = search::<Root>(&mut pos, thread, shared, alpha, beta, depth as i32, 0);
                thread.nodes.flush();

                thread.sort_remaining_root_moves();

                if depth > 1 && thread.stop {
                    break 'asp;
                }

                let bound = if score <= alpha {
                    beta = Score(Params::lerp(alpha.0, beta.0, Params::asp_beta_lerp()));
                    alpha = (score - delta).max(-Score::INFINITE);
                    delta += delta * Params::asp_widen_scale() / 64;
                    Bound::Upper
                } else if score >= beta {
                    beta = (score + delta).min(Score::INFINITE);
                    delta += delta * Params::asp_widen_scale() / 64;
                    Bound::Lower
                } else {
                    Bound::Exact
                };

                if bound == Bound::Exact {
                    break 'asp;
                }

                if thread.id == 0 && info == SearchInfo::Full && options.multipv == 1 {
                    info.depth(thread, shared, options, pos.board());
                }
            }

            thread.sort_searched_root_moves();

            if depth == MAX_DEPTH {
                thread.stop = true;
            }

            let last_pv = thread.pv_idx + 1 == thread.multipv;

            if collect && thread.id == 0 && last_pv && !thread.stop {
                *shared.result.write().unwrap() = thread.root_moves[..thread.multipv].to_vec();
            }

            if last_pv && !thread.stop {
                if let Some(strength) = &mut strength {
                    strength.update(&thread.root_moves, thread.multipv, &mut pos);
                }
                let pv_move = thread.pv_move();

                prev_move = best_move;
                best_move = Some(pv_move.pv[0]);
            }

            if thread.id == 0 {
                const VERBOSE_MULTIPV_DELAY: Duration = Duration::from_millis(1000);

                if last_pv && !thread.stop {
                    duck_stability += 1;
                    if best_move.map(|mv| mv.duck()) != prev_move.map(|mv| mv.duck()) {
                        duck_stability = 0;
                    }

                    move_stability += 1;
                    if best_move != prev_move {
                        move_stability = 0;
                    }

                    if shared.time_man.stop_id(depth, thread.nodes.global()) {
                        shared.time_man.set_stop(true);
                        thread.stop = true;
                    }

                    shared
                        .time_man
                        .deepen(depth, duck_stability, move_stability);
                }

                if info != SearchInfo::None
                    && (thread.stop
                        || (info != SearchInfo::Minimal
                            && (last_pv || shared.time_man.elapsed() >= VERBOSE_MULTIPV_DELAY)))
                {
                    info.depth(thread, shared, options, pos.board());
                }
            }

            if thread.stop {
                break 'id;
            }

            thread.pv_idx += 1;
        }

        depth += 1;
    }

    // Wait for `stop` command if search is infinite
    if shared.time_man.infinite() {
        shared.time_man.wait_for_stop();
    }

    let last_thread = shared.num_searching.fetch_sub(1, Ordering::AcqRel) == 2;

    // The last thread to decrement wakes the main thread, unless the last thread is the main thread.
    if last_thread && thread.id != 0 {
        atomic_wait::wake_all(&shared.num_searching);
    }

    if thread.id == 0 {
        // The main thread ensures all search threads have finished before printing
        if !last_thread {
            let mut num_searching = shared.num_searching.load(Ordering::Acquire);
            while num_searching != 1 {
                atomic_wait::wait(&shared.num_searching, num_searching);
                num_searching = shared.num_searching.load(Ordering::Acquire);
            }
        }

        // All search threads have finished, we are ready for new commands.
        shared
            .best_score
            .store(thread.pv_move().score.0, Ordering::Relaxed);
        shared.num_searching.store(0, Ordering::Release);
    }

    if thread.id == 0 && info != SearchInfo::None {
        let mv = strength
            .as_ref()
            .and_then(Strength::pick)
            .unwrap_or(thread.pv_move().pv[0]);
        println!(
            "bestmove {}",
            mv.display(options.dumb_interface, options.frc)
        );
    }

    // Wake the other threads after printing
    if thread.id == 0 {
        atomic_wait::wake_all(&shared.num_searching);
    }
}

trait NodeType {
    const PV: bool;
    const ROOT: bool;
}

struct Root;
struct PV;
struct NonPV;

impl NodeType for Root {
    const PV: bool = true;
    const ROOT: bool = true;
}

impl NodeType for PV {
    const PV: bool = true;
    const ROOT: bool = false;
}

impl NodeType for NonPV {
    const PV: bool = false;
    const ROOT: bool = false;
}

#[inline]
fn adjust_eval(eval: Score, corr: i32) -> Score {
    (eval + corr).clamp_mate()
}

#[inline]
fn update_pv(thread: &mut ThreadData, mv: Move, ply: usize) {
    let [parent, child] = thread.stack.get_disjoint_mut([ply, ply + 1]).unwrap();
    parent.pv.update(mv, &child.pv);
}

fn search<Node: NodeType>(
    pos: &mut Position,
    thread: &mut ThreadData,
    shared: &SharedData,
    mut alpha: Score,
    beta: Score,
    mut depth: i32,
    ply: usize,
) -> Score {
    if !Node::ROOT && (thread.stop || shared.time_man.stop_search(thread)) {
        shared.time_man.set_stop(true);
        thread.stop = true;

        return Score::ZERO;
    }

    thread.stack[ply].mv = None;
    thread.sel_depth = thread.sel_depth.max(ply);
    if Node::PV {
        thread.stack[ply].pv.clear();
    }

    if depth <= 0 {
        return qsearch::<Node>(pos, thread, shared, alpha, beta, ply);
    }

    if !Node::ROOT {
        thread.nodes.inc();
    }

    // King captured, gg
    if pos.board().try_king(pos.board().stm()).is_none() {
        return Score::mated(ply);
    }

    // 50-move-rule detection
    if pos.board().hmc() >= 100 {
        return Score::draw(ply, thread.nodes.local(), thread.contempt);
    }

    if !Node::ROOT {
        // Three-fold repetition detection
        if pos.repetition(ply) {
            return Score::draw(ply, thread.nodes.local(), thread.contempt);
        }

        // upcoming repetition detection
        let draw_score = Score::draw(ply, thread.nodes.local(), thread.contempt);
        if alpha < draw_score && pos.upcoming_repetition(ply) {
            alpha = draw_score;
            if alpha >= beta {
                return alpha;
            }
        }
    }

    if ply >= MAX_PLY {
        return adjust_eval(
            pos.eval(),
            thread.history.corr(pos.board(), ContCorrIndices::new(pos)),
        );
    }

    /*
    Transposition Table Cutoffs (TT Cutoffs): If we've already searched this position
    and the stored result indicates that its value is outside the window, we can return
    that stored result instead of wasting time searching it again.
    */
    let skip_move = thread.stack[ply].skip_move;
    let tt_entry = shared.tt.probe(pos.board().hash(), ply);
    let mut tt_move = if Node::ROOT && thread.root_depth > 1 {
        Some(thread.root_moves[thread.pv_idx].pv[0])
    } else {
        tt_entry.and_then(|e| e.best_move)
    };

    if !Node::PV
        && skip_move.is_none()
        && let Some(entry) = tt_entry
    {
        let score = entry.score;
        if entry.depth >= depth && entry.bound.matches(score, alpha, beta) {
            if tt_move.is_some() {
                thread.stack[ply].mv = tt_move;
            }
            return score;
        }
    }

    if (!Node::PV || tt_move.is_none())
        && skip_move.is_none()
        && let Some(entry) = shared.tt.probe(pos.board().duckless_hash(), ply)
        && entry.bound == Bound::Lower
        && !entry.score.is_mate()
    {
        let cutoff = !Node::PV && entry.depth >= depth && entry.score >= beta;
        if (cutoff || tt_move.is_none())
            && let Some(mv) = entry.best_move
            && pos.board().is_legal(mv)
        {
            if cutoff {
                thread.stack[ply].mv = Some(mv);
                return entry.score;
            }
            tt_move = Some(mv);
        }
    }

    let raw_eval = if skip_move.is_some() {
        thread.stack[ply].raw_eval.unwrap()
    } else {
        pos.eval()
    };
    let cont_corr_indices = ContCorrIndices::new(pos);
    let corr = thread.history.corr(pos.board(), cont_corr_indices);
    let static_eval = adjust_eval(raw_eval, corr);

    let estimated_score = if let Some(entry) = tt_entry
        && !entry.score.is_mate()
        && skip_move.is_none()
        && entry.bound.matches(entry.score, static_eval, static_eval)
    {
        entry.score
    } else {
        static_eval
    };

    let improving = {
        let prev2 = ply.wrapping_sub(2);
        let prev4 = ply.wrapping_sub(4);

        if ply >= 2 && thread.stack[prev2].static_eval.is_some() {
            static_eval > thread.stack[prev2].static_eval
        } else if ply >= 4 && thread.stack[prev4].static_eval.is_some() {
            static_eval > thread.stack[prev4].static_eval
        } else {
            true
        }
    };

    thread.stack[ply].raw_eval = Some(raw_eval);
    thread.stack[ply].static_eval = Some(static_eval);
    thread.stack[ply].reduction = 0;

    let threats = pos.board().threats(!pos.board().stm());
    let king_attacked = threats.has(pos.board().king(pos.board().stm()));

    if !Node::PV && skip_move.is_none() {
        /*
        Hindsight Extension:
        If this node was heavily reduced by the parent,
        but the node is improving static eval, then extend
        this node.
        */
        let prev_stack = &thread.stack[ply - 1];
        if prev_stack.reduction >= Params::hindsight_ext_red()
            && let Some(prev_eval) = prev_stack.static_eval
            && static_eval + prev_eval < 0
        {
            depth = (depth + 1).min(MAX_DEPTH as i32);
        }

        /*
        Reverse Futility Pruning: If our evaluation of the position is already
        so high that even a pessimistic estimate is still above beta, we can
        be reasonably confident that a further search will also fail high.
        */
        if !king_attacked
            && depth <= 8
            && estimated_score - Params::rfp_margin(depth, corr, improving) >= beta
            && !estimated_score.is_win()
            && !beta.is_loss()
        {
            return Score(Params::lerp(estimated_score.0, beta.0, Params::rfp_lerp()));
        }

        /*
        Razoring: If our evaluation of the position is so far below alpha
        that it seems hopeless, we can be reasonably confident that a further
        search won't make a difference and will cause a fail low.
        */
        if static_eval + Params::razor_margin(depth) <= alpha {
            let score = qsearch::<NonPV>(pos, thread, shared, alpha, alpha + 1, ply);
            if score <= alpha {
                return score;
            }
        }

        /*
        Null Move Reductions: There is almost always a better alternative to
        doing nothing; if fail high despite giving our opponent a move, our best
        legal move will likely also fail high. However, due to the prevalence of
        duckzwang, we trial a large reduction instead of doing a full prune.
        A prune is done only after a second null move passes in an NMR subtree.
        The duck is taken off the board for the null move to allow opponent to
        put it wherever they want.
        */
        if depth >= 4
            && thread.nmr_ply != Some(ply)
            && thread.stack[ply - 1].mv.is_some()
            && estimated_score >= beta + Params::nmr_margin()
            && !(pos.board().pieces(Piece::King) | pos.board().pieces(Piece::Pawn)
                == pos.board().occupied_duckless())
        {
            let r = Params::nmr_reduction(depth);
            pos.make_null_move();
            let score = -search::<NonPV>(pos, thread, shared, -beta, -beta + 1, depth - r, ply + 1);
            pos.unmake_null_move();

            if thread.stop {
                return Score::ZERO;
            }

            if score >= beta {
                if thread.nmr_ply.is_some() {
                    return score;
                } else {
                    thread.nmr_ply = Some(ply);
                    let score = search::<NonPV>(pos, thread, shared, alpha, beta, depth / 2, ply);
                    thread.nmr_ply = None;
                    if score >= beta {
                        return score;
                    }
                }
            }
        }
    }

    // Internal Iterative Deepening
    if !Node::ROOT
        && Node::PV
        && depth >= 5
        && skip_move.is_none()
        && tt_move.is_none()
        && thread.id == 0
    {
        let iid_depth = Params::iid_depth(depth);

        thread.iid_iteration += 1;
        _ = search::<PV>(pos, thread, shared, alpha, beta, iid_depth, ply);
        thread.iid_iteration -= 1;

        let entry = shared.tt.probe(pos.board().hash(), ply);
        if thread.iid_iteration > 0
            && let Some(entry) = entry
            && entry.depth >= depth
        {
            return entry.score;
        }
        tt_move = entry.and_then(|e| e.best_move);
    }

    thread.move_stack.push_ply();

    let mut best_move = None;
    let mut best_move_depth = depth;
    let mut best_score = None;
    let mut legal_moves = 0;
    let mut searched_moves = 0;
    let mut failed_quiets = Vec::new();
    let mut failed_noisies = Vec::new();
    let neutral_ducks = pos.board().neutral_ducks();
    let prune_neutrals = !Node::PV && depth <= 8 && !alpha.is_mate() && !beta.is_mate();
    let mut move_picker = MovePicker::new(
        tt_move,
        Params::mp_see_threshold(),
        threats,
        neutral_ducks,
        prune_neutrals,
        prune_neutrals,
    );
    let mut move_counts: [[u8; Square::COUNT]; Square::COUNT] = [[0; Square::COUNT]; Square::COUNT];
    let mut duck_counts: [u8; Square::COUNT] = [0; Square::COUNT];
    let mut duck_refutations = [(None, Bitboard::EMPTY); Square::COUNT];
    let mut duck_safety = [(None, Bitboard::FULL); Square::COUNT];
    let mut unique_ducks = 0;
    let mut unique_moves = 0;
    let mut bound = Bound::Upper;

    let cont_indices = ContIndices::new(pos);
    while let Some(mv) = move_picker.next(pos, thread, cont_indices) {
        if Node::ROOT && !thread.is_legal_root_move(mv) {
            continue;
        }

        if skip_move == Some(mv) {
            continue;
        }

        let (src, dest, duck) = (mv.src(), mv.dest(), mv.duck());
        let piece_move = Some((src, mv.flag()));
        let is_quiet = mv.flag().is_quiet();
        let base_reduction = Params::lmr(depth, unique_moves);
        let lmr_depth = depth.saturating_sub(base_reduction / 1024);

        let lmr_history = if is_quiet {
            Params::quiet_lmr_history(thread, pos, threats, cont_indices, mv)
        } else {
            Params::noisy_lmr_history(thread, pos, mv)
        };

        let duck_history = thread.history.duck(pos.board(), mv);
        legal_moves += 1;

        let is_nonmated = best_score.is_some_and(|s: Score| !s.is_loss());
        if is_nonmated {
            /*
            Duck Refutations: If the opponent immediately refutes a duck move,
            we can skip the rest of the duck moves that don't block the refutation(s).
            */
            if duck_refutations[dest].0 == piece_move && duck_refutations[dest].1.has(mv.duck()) {
                // FIXME: WakWak is blind to some repetitions because it doesn't block the opponent's "refutation"
                continue;
            }

            /*
            Futility Pruning: If we are unlikely to raise alpha with a quiet move, we do skip
            quiet moves.
            */
            let fp_history = Params::fp_history(thread, pos, threats, cont_indices, mv);
            if is_quiet
                && lmr_depth <= 8
                && static_eval + Params::fp_margin(lmr_depth, fp_history) <= alpha
            {
                move_picker.skip_quiets();
                continue;
            }

            /*
            History Pruning (HP): Prune quiet moves with terrible history scores
            */
            if is_quiet
                && Params::quiet_hp_history(thread, pos, threats, cont_indices, mv)
                    < Params::quiet_hp_margin(depth)
            {
                move_picker.skip_quiets();
                continue;
            }

            /*
            Duck Count Pruning (DCP): After a certain number of moves containing a
            given duck move, we can be reasonably confident that any move containing
            that duck won't be much better, so we can skip the rest of them
            */
            if !king_attacked
                && !Node::PV
                && is_quiet
                && duck_counts[duck] as i32
                    >= Params::dcp_threshold(
                        depth,
                        improving,
                        duck_history,
                        thread.history.duck_count(pos.board(), mv),
                    )
            {
                continue;
            }

            /*
            Move Count Pruning (MCP): After a certain number of moves containing
            a given chess move, we can be reasonably confident they're not gonna
            get much better, so we can skip the rest of them.
            */
            if move_counts[src][dest]
                >= Params::mcp_threshold(lmr_depth, is_quiet, improving, duck_history) as u8
            {
                continue;
            }

            /*
            Unique Duck Pruning (UDP) After we have encountered enough duck placements, we can be
            reasonably confident that no future duck will improve our position, so we skip it.
             */
            if is_quiet
                && duck_counts[duck] == 0
                && unique_ducks > Params::udp_threshold(depth, duck_history)
            {
                continue;
            }

            /*
            Unique Move Pruning (UMP) After a certain number of unique moves (ignoring ducks), we can
            apply pruning similar to LMP in normal chess, to skip late quiet moves
             */
            if is_quiet
                && move_counts[src][dest] == 0
                && unique_moves > Params::ump_threshold(depth)
            {
                continue;
            }

            /*
            SEE Pruning: Prune moves that have bad SEE score idk
            */
            let see_history = Params::see_history(thread, pos, cont_indices, mv);
            if depth <= 10
                && move_picker.stage() >= Stage::YieldQuiets
                && !pos
                    .board()
                    .cmp_see(mv, Params::see_margin(depth, see_history, is_quiet))
            {
                continue;
            }
        }

        /*
        Singular Extensions: Do a reduced search with the TT move excluded. If the search
        fails low, we can extend the TT move because it is superior to all the alternatives.
        */
        let mut ext = 0;
        if !Node::ROOT
            && depth >= 6
            && skip_move.is_none()
            && let Some(entry) = tt_entry
            && entry.best_move == Some(mv)
            && entry.depth + 3 >= depth
            && entry.bound != Bound::Upper
            && !entry.score.is_mate()
        {
            let s_beta = entry.score - depth * Params::se_beta() / 64;
            let s_depth = Params::lerp(0, depth, Params::se_depth_lerp());

            thread.stack[ply].skip_move = Some(mv);
            let s_score = search::<NonPV>(pos, thread, shared, s_beta - 1, s_beta, s_depth, ply);
            thread.stack[ply].skip_move = None;

            if s_score < s_beta {
                ext = 1;

                if !Node::PV && s_score + Params::se_dext() < s_beta {
                    ext = 2
                        + i32::from(is_quiet && s_score + Params::se_text() < s_beta)
                        + i32::from(is_quiet && s_score + Params::se_qext() < s_beta);
                }
            } else if entry.score >= beta {
                ext = -1;
            }
        }

        if duck_safety[dest].0 != Some(src) {
            duck_safety[dest] = (Some(src), pos.board().king_capture_blocks_after(mv));
        }
        let safe = duck_safety[dest].1;

        move_counts[src][dest] += 1;
        unique_moves += (move_counts[src][dest] == 1) as i32;
        duck_counts[duck] += 1;
        unique_ducks += (duck_counts[duck] == 1) as i32;
        pos.make_move(mv);

        /*
        Duck or Die Pruning: Treat duck moves that let the opponent capture
        the king as instant losses, unless it is a repetition.
        */
        let mut move_depth = depth;
        let score = if !safe.has(mv.duck()) && pos.board().hmc() < 100 && !pos.repetition(ply + 1) {
            // Clear the previous child's continuation because this move skips recursive search.
            thread.stack[ply + 1].pv.clear();
            thread.stack[ply + 1].mv = None;
            Score::mated(ply + 2)
        } else {
            let new_depth = depth + ext - 1;
            move_depth = new_depth + 1;

            let mut score = -Score::INFINITE;
            if !Node::PV || legal_moves > 1 {
                let lmr_threshold = 1 + i32::from(Node::ROOT) + i32::from(Node::PV);
                let lmr = if depth >= 3 && searched_moves > lmr_threshold && is_quiet {
                    let mut r = base_reduction;
                    r += Params::lmr_pv() * !Node::PV as i32;
                    r += Params::lmr_imp() * !improving as i32;
                    r += Params::lmr_exact() * (bound == Bound::Exact) as i32;
                    r += Params::lmr_duck_count()
                        * (duck_counts[duck] as i32
                            > 1 + thread.history.duck_count(pos.board(), mv))
                            as i32;
                    r -= Params::lmr_in_check() * pos.board().in_check() as i32;
                    r -= Params::lmr_history() * lmr_history / 1024;
                    r -= Params::lmr_corr() * corr.abs() / 1024;
                    r
                } else {
                    0
                };

                let lmr_depth = (new_depth - lmr / 1024).max(1).min(new_depth);
                move_depth = (new_depth + 1 - lmr / 1024).max(0);

                thread.stack[ply].reduction = lmr;
                score =
                    -search::<NonPV>(pos, thread, shared, -alpha - 1, -alpha, lmr_depth, ply + 1);
                thread.stack[ply].reduction = 0;

                if score > alpha && lmr > 0 {
                    move_depth = new_depth + 1;
                    score = -search::<NonPV>(
                        pos,
                        thread,
                        shared,
                        -alpha - 1,
                        -alpha,
                        new_depth,
                        ply + 1,
                    );
                }
            }
            if Node::PV && (legal_moves == 1 || score > alpha) {
                move_depth = new_depth + 1;
                score = -search::<PV>(pos, thread, shared, -beta, -alpha, new_depth, ply + 1);
            }
            score
        };
        pos.unmake_move();

        if thread.stop {
            thread.move_stack.pop_ply();
            return Score::ZERO;
        }

        if Node::ROOT {
            let root_move_idx = thread.get_root_move_idx(mv);
            let root_move = &mut thread.root_moves[root_move_idx];

            root_move.window_score = score;

            if searched_moves == 0 || score > alpha {
                root_move.searched_depth = thread.root_depth;
                root_move.sel_depth = thread.sel_depth;

                root_move.display_score = score;
                root_move.score = score;

                root_move.bound = Bound::Exact;

                if score <= alpha {
                    root_move.display_score = alpha;
                    root_move.bound = Bound::Upper;
                } else if score >= beta {
                    root_move.display_score = beta;
                    root_move.bound = Bound::Lower;
                }

                root_move.pv.update(mv, &thread.stack[1].pv);
            } else {
                root_move.score = -Score::INFINITE;
            }
        }

        // Duck Refutations
        if let Some(reply) = thread.stack[ply + 1].mv {
            let refuted = !(between(reply.src(), reply.dest()) | reply.dest() | reply.duck());

            if duck_refutations[dest].0 == piece_move {
                duck_refutations[dest].1 |= refuted;
            } else {
                duck_refutations[dest] = (piece_move, refuted);
            }
        }

        searched_moves += 1;

        if score > best_score {
            best_score = Some(score);
        }

        if score > alpha {
            alpha = score;
            best_move = Some(mv);
            best_move_depth = move_depth;
            thread.stack[ply].mv = best_move;
            bound = Bound::Exact;
            if Node::PV {
                update_pv(thread, mv, ply);
            }

            if score >= beta {
                bound = Bound::Lower;
                thread.history.update(
                    pos.board(),
                    threats,
                    cont_indices,
                    depth,
                    best_move.unwrap(),
                    &duck_counts,
                    &failed_quiets,
                    &failed_noisies,
                );
                break;
            }
        }

        if best_move != Some(mv) {
            if mv.flag().is_noisy() {
                failed_noisies.push(mv);
            } else {
                failed_quiets.push(mv);
            }
        }
    }

    thread.move_stack.pop_ply();

    // Stalemate detection
    if legal_moves == 0 {
        return if skip_move.is_some() {
            alpha
        } else {
            Score::mate(ply)
        };
    }

    let best_score = best_score.unwrap();

    if pos.board().duck().is_some()
        && skip_move.is_none()
        && best_move.is_some()
        && matches!(bound, Bound::Exact | Bound::Lower)
        && !best_score.is_mate()
    {
        shared.tt.insert(
            pos.board().duckless_hash(),
            best_move,
            best_score,
            best_move_depth,
            ply,
            Bound::Lower,
        );
    }

    if skip_move.is_none() && (!Node::ROOT || thread.pv_idx == 0) {
        shared.tt.insert(
            pos.board().hash(),
            best_move,
            best_score,
            best_move_depth,
            ply,
            bound,
        );
    }

    let static_eval = adjust_eval(
        raw_eval,
        thread.history.corr(pos.board(), cont_corr_indices),
    );
    if thread.contempt == 0
        && skip_move.is_none()
        && best_move.is_none_or(|mv| mv.flag().is_quiet())
        && bound.matches(best_score, static_eval, static_eval)
    {
        thread.history.update_corr(
            pos.board(),
            cont_corr_indices,
            depth,
            best_score,
            static_eval,
        );
    }

    best_score
}

fn qsearch<Node: NodeType>(
    pos: &mut Position,
    thread: &mut ThreadData,
    shared: &SharedData,
    mut alpha: Score,
    beta: Score,
    ply: usize,
) -> Score {
    if thread.stop || shared.time_man.stop_search(thread) {
        shared.time_man.set_stop(true);
        thread.stop = true;

        return Score::ZERO;
    }

    debug_assert!(ply > 0 && ply <= MAX_PLY);
    debug_assert!(-Score::INFINITE <= alpha && alpha < beta && beta <= Score::INFINITE);
    debug_assert!(Node::PV || alpha == beta - 1);

    thread.nodes.inc();
    thread.stack[ply].mv = None;
    thread.stack[ply].qsearch_cutoff = false;
    thread.sel_depth = thread.sel_depth.max(ply);
    if Node::PV {
        thread.stack[ply].pv.clear();
    }

    // King captured, gg
    if pos.board().try_king(pos.board().stm()).is_none() {
        return Score::mated(ply);
    }

    // 50-move-rule + threefold repetition detection
    if pos.board().hmc() >= 100 || pos.repetition(ply) {
        return Score::draw(ply, thread.nodes.local(), thread.contempt);
    }

    // upcoming repetition detection
    let draw_score = Score::draw(ply, thread.nodes.local(), thread.contempt);
    if alpha < draw_score && pos.upcoming_repetition(ply) {
        alpha = draw_score;
        if alpha >= beta {
            return alpha;
        }
    }

    if ply >= MAX_PLY {
        return adjust_eval(
            pos.eval(),
            thread.history.corr(pos.board(), ContCorrIndices::new(pos)),
        );
    }

    // Transposition Table Cutoffs
    let tt_entry = shared.tt.probe(pos.board().hash(), ply);

    // Only use noisy TT moves
    let tt_move = tt_entry
        .and_then(|e| e.best_move)
        .filter(|mv| mv.flag().is_noisy());

    if let Some(entry) = tt_entry {
        let score = entry.score;
        if entry.bound.matches(score, alpha, beta) {
            if tt_move.is_some() {
                thread.stack[ply].mv = tt_move;
            }
            return score;
        }
    }

    let raw_eval = pos.eval();
    let cont_corr_indices = ContCorrIndices::new(pos);
    let corr = thread.history.corr(pos.board(), cont_corr_indices);
    let static_eval = adjust_eval(raw_eval, corr);

    // Stand-pat
    let mut best_score = static_eval;
    if best_score >= beta {
        return best_score;
    }
    if best_score > alpha {
        alpha = best_score;
    }

    thread.stack[ply].raw_eval = Some(raw_eval);
    thread.stack[ply].static_eval = Some(static_eval);
    thread.move_stack.push_ply();

    let mut move_counts: [[u8; Square::COUNT]; Square::COUNT] = [[0; Square::COUNT]; Square::COUNT];
    let mut duck_counts: [u8; Square::COUNT] = [0; Square::COUNT];
    let mut duck_refutations = [Bitboard::EMPTY; Square::COUNT];
    let mut duck_safety = [(None, Bitboard::FULL); Square::COUNT];
    let threats = pos.board().threats(!pos.board().stm());
    let neutral_ducks = pos.board().neutral_ducks();
    let prune_noisy_neutrals = !Node::PV && !alpha.is_mate() && !beta.is_mate();
    let mut move_picker = MovePicker::new(
        tt_move,
        Params::mp_qs_see_threshold(),
        threats,
        neutral_ducks,
        false,
        prune_noisy_neutrals,
    );
    move_picker.skip_quiets();
    move_picker.skip_bad_noisies();
    let mut best_move = None;
    let mut bound = Bound::Upper;

    let cont_indices = ContIndices::new(pos);
    while let Some(mv) = move_picker.next(pos, thread, cont_indices) {
        let (src, dest, duck) = (mv.src(), mv.dest(), mv.duck());

        // Duck Refutations
        if duck_refutations[dest].has(mv.duck()) {
            continue;
        }

        // Duck Count Pruning (DCP)
        if duck_counts[duck] >= 2 {
            continue;
        }

        // Late Duck Pruning (LDP)
        if move_counts[src][dest] >= 2 {
            continue;
        }

        if duck_safety[dest].0 != Some(src) {
            duck_safety[dest] = (Some(src), pos.board().king_capture_blocks_after(mv));
        }
        let safe = duck_safety[dest].1;

        move_counts[src][dest] += 1;
        duck_counts[duck] += 1;

        pos.make_move(mv);

        // Duck or Die Pruning
        let score = if !safe.has(mv.duck()) && pos.board().hmc() < 100 && !pos.repetition(ply + 1) {
            // Clear the previous child's continuation because this move skips recursive search.
            thread.stack[ply + 1].pv.clear();
            thread.stack[ply + 1].mv = None;
            Score::mated(ply + 2)
        } else {
            -qsearch::<Node>(pos, thread, shared, -beta, -alpha, ply + 1)
        };

        pos.unmake_move();

        if thread.stop {
            thread.move_stack.pop_ply();
            return Score::ZERO;
        }

        // Duck Refutations
        if let Some(reply) = thread.stack[ply + 1].mv {
            let refuted = !(between(reply.src(), reply.dest()) | reply.dest() | reply.duck());
            duck_refutations[dest] |= refuted;
            if thread.stack[ply + 1].qsearch_cutoff {
                thread.history.update_refutation(pos.board(), mv, reply);
            }
        }

        if score > best_score {
            best_score = score;
        }

        if score > alpha {
            alpha = score;
            best_move = Some(mv);
            bound = Bound::Exact;
            thread.stack[ply].mv = Some(mv);
            if Node::PV {
                update_pv(thread, mv, ply);
            }

            if score >= beta {
                bound = Bound::Lower;
                thread.stack[ply].qsearch_cutoff = true;
                break;
            }
        }
    }

    thread.move_stack.pop_ply();

    if !best_score.is_mate() && best_score >= beta {
        best_score = Score(Params::lerp(beta.0, best_score.0, Params::asp_beta_lerp()));
    }

    shared
        .tt
        .insert(pos.board().hash(), best_move, best_score, 0, ply, bound);

    best_score
}
