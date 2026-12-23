use crate::{
    control::{
        is_copy_payload_type, render_terminator_for_execution, resolve_entry_switch_info,
        routine_error_type,
    },
    instructions::{
        current_hoisted_slices, hoisted_slice_for, is_optional_borrow_slot,
        render_borrow_or_local_name, render_core_instruction_for_execution_with_cache,
        render_local_name, render_result_assignment, with_direct_borrows, with_hoisted_slices,
        LastUseMoveKind,
    },
    mangle_local_name, BackendError, BackendErrorKind, BackendResult,
};
use fol_lower::{
    LoweredBlockId, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLocalId,
    LoweredPlaceProj, LoweredQueryRelation, LoweredRoutine, LoweredSwitchCase, LoweredTerminator,
    LoweredType, LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;
use fol_types::TargetExecution;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug)]
struct CfgInfo {
    block_count: usize,
    rpo: Vec<usize>,
    succs: Vec<Vec<usize>>,
    idom: Vec<Option<usize>>,
    idom_children: Vec<Vec<usize>>,
    forward_pred_count: Vec<usize>,
    always_terminates: Vec<bool>,
    ipdom: Vec<Option<usize>>,
    loop_bodies: BTreeMap<usize, BTreeSet<usize>>,
    loop_exits: BTreeMap<usize, Option<usize>>,
    reducible_loops: BTreeSet<usize>,
}

#[derive(Debug)]
enum Stmt {
    BlockInstrs {
        block: LoweredBlockId,
    },
    Terminator {
        block: LoweredBlockId,
    },
    Break(usize),
    Continue(usize),
    If {
        condition: LoweredLocalId,
        then_branch: Scope,
        else_branch: Scope,
    },
    Switch {
        block: LoweredBlockId,
        scrutinee: LoweredLocalId,
        cases: Vec<(LoweredSwitchCase, LoweredBlockId, Scope)>,
        default: Option<Scope>,
    },
    Loop {
        header: usize,
        body: Scope,
    },
}

#[derive(Debug, Default)]
struct Scope {
    id: usize,
    stmts: Vec<Stmt>,
}

#[derive(Clone, Copy)]
struct LoopFrame {
    header: usize,
    exit: Option<usize>,
}

fn block_successors(terminator: &LoweredTerminator) -> Vec<usize> {
    match terminator {
        LoweredTerminator::Jump { target } => vec![target.0],
        LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        } => {
            if then_block == else_block {
                vec![then_block.0]
            } else {
                vec![then_block.0, else_block.0]
            }
        }
        LoweredTerminator::Switch { cases, default, .. } => {
            let mut out = Vec::with_capacity(cases.len() + 1);
            for (_, target) in cases {
                if !out.contains(&target.0) {
                    out.push(target.0);
                }
            }
            if let Some(d) = default {
                if !out.contains(&d.0) {
                    out.push(d.0);
                }
            }
            out
        }
        LoweredTerminator::Return { .. }
        | LoweredTerminator::Report { .. }
        | LoweredTerminator::Panic { .. }
        | LoweredTerminator::Unreachable => Vec::new(),
    }
}

fn analyze_cfg(routine: &LoweredRoutine) -> Option<CfgInfo> {
    let n = routine.blocks.len();
    if n == 0 || routine.entry_block.0 >= n {
        return None;
    }
    let mut succs = vec![Vec::new(); n];
    for (idx, block) in routine.blocks.iter().enumerate() {
        let term = block.terminator.as_ref()?;
        succs[idx] = block_successors(term);
        if succs[idx].iter().any(|&s| s >= n) {
            return None;
        }
    }

    let mut reachable = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    fn dfs(u: usize, succs: &[Vec<usize>], visited: &mut [bool], postorder: &mut Vec<usize>) {
        visited[u] = true;
        for &v in &succs[u] {
            if !visited[v] {
                dfs(v, succs, visited, postorder);
            }
        }
        postorder.push(u);
    }
    dfs(
        routine.entry_block.0,
        &succs,
        &mut reachable,
        &mut postorder,
    );
    let mut rpo = postorder;
    rpo.reverse();

    let mut rpo_idx = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        rpo_idx[b] = i;
    }

    let mut preds = vec![Vec::new(); n];
    for &u in &rpo {
        for &v in &succs[u] {
            if reachable[v] {
                preds[v].push(u);
            }
        }
    }

    // Cooper-Harvey-Kennedy iterative dominators.
    let entry = routine.entry_block.0;
    let mut idom = vec![None; n];
    idom[entry] = Some(entry);
    let intersect = |mut b1: usize, mut b2: usize, idom: &[Option<usize>]| -> usize {
        while b1 != b2 {
            while rpo_idx[b1] > rpo_idx[b2] {
                b1 = idom[b1].expect("processed dominator");
            }
            while rpo_idx[b2] > rpo_idx[b1] {
                b2 = idom[b2].expect("processed dominator");
            }
        }
        b1
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &rpo {
            if b == entry {
                continue;
            }
            let mut new_idom = None;
            for &p in &preds[b] {
                if idom[p].is_some() {
                    new_idom = Some(match new_idom {
                        None => p,
                        Some(cur) => intersect(p, cur, &idom),
                    });
                }
            }
            if idom[b] != new_idom {
                idom[b] = new_idom;
                changed = true;
            }
        }
    }

    let dominates = |a: usize, mut b: usize| -> bool {
        loop {
            if a == b {
                return true;
            }
            match idom[b] {
                Some(parent) if parent != b => b = parent,
                _ => return false,
            }
        }
    };

    // Natural loop detection via backedges u -> h where h dominates u.
    let mut loop_bodies: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &u in &rpo {
        for &h in &succs[u] {
            if dominates(h, u) {
                let body = loop_bodies.entry(h).or_default();
                body.insert(h);
                let mut work = VecDeque::new();
                if body.insert(u) {
                    work.push_back(u);
                }
                while let Some(curr) = work.pop_front() {
                    for &p in &preds[curr] {
                        if body.insert(p) {
                            work.push_back(p);
                        }
                    }
                }
            }
        }
    }

    let mut idom_children = vec![Vec::new(); n];
    let mut forward_pred_count = vec![0usize; n];
    for &b in &rpo {
        if b != entry {
            if let Some(parent) = idom[b] {
                idom_children[parent].push(b);
            }
        }
        forward_pred_count[b] = preds[b].iter().filter(|&&p| !dominates(b, p)).count();
    }

    let mut always_terminates = vec![false; n];
    for &b in &rpo {
        if succs[b].is_empty() {
            always_terminates[b] = true;
        }
    }
    let mut term_changed = true;
    while term_changed {
        term_changed = false;
        for &b in &rpo {
            if !always_terminates[b]
                && !succs[b].is_empty()
                && succs[b].iter().all(|&s| always_terminates[s])
            {
                always_terminates[b] = true;
                term_changed = true;
            }
        }
    }

    // Process natural loops outermost-first so inner loops recognize outer loop exits.
    let mut headers_outer_first: Vec<usize> = loop_bodies.keys().copied().collect();
    headers_outer_first.sort_by_key(|&h| rpo_idx[h]);

    let mut reducible_loops = BTreeSet::new();
    let mut loop_exits: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    for h in headers_outer_first {
        let Some(body) = loop_bodies.get_mut(&h) else {
            continue;
        };

        let mut is_reducible = true;
        let mut exits = BTreeSet::new();
        for &b in body.iter() {
            if b != h {
                for &p in &preds[b] {
                    if !body.contains(&p) {
                        is_reducible = false;
                    }
                }
            }
            for &s in &succs[b] {
                if !body.contains(&s) {
                    exits.insert(s);
                }
            }
        }
        if !is_reducible {
            continue;
        }
        let outer_targets: BTreeSet<usize> = reducible_loops
            .iter()
            .filter(|&&outer| outer != h && dominates(outer, h))
            .flat_map(|&outer| {
                std::iter::once(outer).chain(loop_exits.get(&outer).copied().flatten())
            })
            .collect();
        let normal_exits: Vec<usize> = exits
            .iter()
            .copied()
            .filter(|e| !outer_targets.contains(e))
            .collect();
        if normal_exits.len() <= 1 {
            reducible_loops.insert(h);
            loop_exits.insert(h, normal_exits.into_iter().next());
        } else {
            // Collect blocks reachable from loop exits without re-entering the body or outer targets.
            let mut reachable = BTreeSet::new();
            let mut rwork: VecDeque<usize> = normal_exits.iter().copied().collect();
            while let Some(u) = rwork.pop_front() {
                if !reachable.insert(u) {
                    continue;
                }
                for &s in &succs[u] {
                    if !body.contains(&s) && !outer_targets.contains(&s) && !reachable.contains(&s)
                    {
                        rwork.push_back(s);
                    }
                }
            }
            let try_absorb = |candidate_exit: Option<usize>| -> Option<BTreeSet<usize>> {
                let mut absorbed = BTreeSet::new();
                let mut work: VecDeque<usize> = normal_exits
                    .iter()
                    .copied()
                    .filter(|&e| Some(e) != candidate_exit)
                    .collect();
                while let Some(u) = work.pop_front() {
                    if Some(u) == candidate_exit || body.contains(&u) || outer_targets.contains(&u)
                    {
                        continue;
                    }
                    if !dominates(h, u) {
                        return None;
                    }
                    if !absorbed.insert(u) {
                        continue;
                    }
                    for &s in &succs[u] {
                        if Some(s) != candidate_exit
                            && !body.contains(&s)
                            && !outer_targets.contains(&s)
                            && !absorbed.contains(&s)
                        {
                            work.push_back(s);
                        }
                    }
                }
                for &u in &absorbed {
                    for &p in &preds[u] {
                        if !body.contains(&p) && !absorbed.contains(&p) {
                            return None;
                        }
                    }
                }
                Some(absorbed)
            };
            // Rank candidates: avoid absorbing shared terminating blocks, keep multi-pred exits outside,
            // prefer non-terminating exits, then smallest absorbed region.
            let rank = |cand: Option<usize>, absorbed: &BTreeSet<usize>| {
                let shared_term_in_abs = absorbed
                    .iter()
                    .filter(|&&u| {
                        always_terminates[u]
                            && preds[u]
                                .iter()
                                .filter(|p| body.contains(p) || absorbed.contains(p))
                                .count()
                                >= 2
                    })
                    .count();
                let (cand_non_term, cand_preds, cand_rpo) = match cand {
                    Some(c) => {
                        let cpreds = preds[c]
                            .iter()
                            .filter(|p| body.contains(p) || absorbed.contains(p))
                            .count();
                        (always_terminates[c], usize::MAX - cpreds, rpo_idx[c])
                    }
                    None => (true, usize::MAX, usize::MAX),
                };
                (
                    shared_term_in_abs,
                    cand_preds,
                    cand_non_term,
                    absorbed.len(),
                    cand_rpo,
                )
            };
            let mut best: Option<(Option<usize>, BTreeSet<usize>)> = None;
            if let Some(absorbed) = try_absorb(None) {
                best = Some((None, absorbed));
            }
            for &cand in &reachable {
                if let Some(absorbed) = try_absorb(Some(cand)) {
                    let is_better = match &best {
                        None => true,
                        Some((best_exit, best_abs)) => {
                            rank(Some(cand), &absorbed) < rank(*best_exit, best_abs)
                        }
                    };
                    if is_better {
                        best = Some((Some(cand), absorbed));
                    }
                }
            }
            if let Some((exit, absorbed)) = best {
                body.extend(absorbed);
                reducible_loops.insert(h);
                loop_exits.insert(h, exit);
            }
        }
    }

    // Post-dominators with virtual exit node `n`.
    let exit_node = n;
    let total = n + 1;
    let mut rev_succs = vec![Vec::new(); total];
    let mut rev_preds = vec![Vec::new(); total];
    for &u in &rpo {
        if succs[u].is_empty() {
            rev_succs[exit_node].push(u);
            rev_preds[u].push(exit_node);
        } else {
            for &v in &succs[u] {
                rev_succs[v].push(u);
                rev_preds[u].push(v);
            }
        }
    }
    // Connect exitless loop headers to virtual exit so reversed DFS reaches them.
    for (&h, exit) in &loop_exits {
        if exit.is_none() {
            rev_succs[exit_node].push(h);
            rev_preds[h].push(exit_node);
        }
    }
    let mut rev_visited = vec![false; total];
    let mut rev_post = Vec::with_capacity(total);
    dfs(exit_node, &rev_succs, &mut rev_visited, &mut rev_post);
    let mut rev_rpo = rev_post;
    rev_rpo.reverse();
    let mut rev_rpo_idx = vec![usize::MAX; total];
    for (i, &b) in rev_rpo.iter().enumerate() {
        rev_rpo_idx[b] = i;
    }
    let mut pdom = vec![None; total];
    pdom[exit_node] = Some(exit_node);
    let p_intersect = |mut b1: usize, mut b2: usize, pdom: &[Option<usize>]| -> usize {
        while b1 != b2 {
            while rev_rpo_idx[b1] > rev_rpo_idx[b2] {
                b1 = pdom[b1].expect("processed post-dominator");
            }
            while rev_rpo_idx[b2] > rev_rpo_idx[b1] {
                b2 = pdom[b2].expect("processed post-dominator");
            }
        }
        b1
    };
    let mut pchanged = true;
    while pchanged {
        pchanged = false;
        for &b in &rev_rpo {
            if b == exit_node {
                continue;
            }
            let mut new_pdom = None;
            for &p in &rev_preds[b] {
                if pdom[p].is_some() {
                    new_pdom = Some(match new_pdom {
                        None => p,
                        Some(cur) => p_intersect(p, cur, &pdom),
                    });
                }
            }
            if pdom[b] != new_pdom {
                pdom[b] = new_pdom;
                pchanged = true;
            }
        }
    }
    let ipdom = (0..n)
        .map(|b| pdom[b].filter(|&p| p != exit_node && p != b))
        .collect();

    Some(CfgInfo {
        block_count: n,
        rpo,
        succs,
        idom,
        idom_children,
        forward_pred_count,
        always_terminates,
        ipdom,
        loop_bodies,
        loop_exits,
        reducible_loops,
    })
}

impl CfgInfo {
    fn dominates(&self, a: usize, mut b: usize) -> bool {
        loop {
            if a == b {
                return true;
            }
            match self.idom[b] {
                Some(parent) if parent != b => b = parent,
                _ => return false,
            }
        }
    }
}

struct Builder<'a> {
    routine: &'a LoweredRoutine,
    cfg: &'a CfgInfo,
    next_scope_id: usize,
    emitted: Vec<bool>,
}

impl<'a> Builder<'a> {
    fn new_scope(&mut self) -> Scope {
        let id = self.next_scope_id;
        self.next_scope_id += 1;
        Scope {
            id,
            stmts: Vec::new(),
        }
    }

    fn build_region(
        &mut self,
        mut current: usize,
        stop: Option<usize>,
        loop_stack: &mut Vec<LoopFrame>,
    ) -> Option<Scope> {
        let mut scope = self.new_scope();
        loop {
            if let Some(frame) = loop_stack.iter().rev().find(|f| f.header == current) {
                scope.stmts.push(Stmt::Continue(frame.header));
                break;
            }
            if let Some(frame) = loop_stack.iter().rev().find(|f| f.exit == Some(current)) {
                scope.stmts.push(Stmt::Break(frame.header));
                break;
            }
            if Some(current) == stop {
                break;
            }
            if self.cfg.reducible_loops.contains(&current) {
                let exit = self.cfg.loop_exits.get(&current).copied().flatten();
                let header = current;
                loop_stack.push(LoopFrame { header, exit });
                let body = self.build_loop_body(header, loop_stack)?;
                loop_stack.pop();
                scope.stmts.push(Stmt::Loop { header, body });
                if let Some(next) = exit {
                    current = next;
                    continue;
                }
                break;
            }
            if self.emitted[current] {
                return None;
            }
            self.emitted[current] = true;
            let block_id = LoweredBlockId(current);
            let block = self.routine.blocks.get(block_id)?;
            if !block.instructions.is_empty() {
                scope.stmts.push(Stmt::BlockInstrs { block: block_id });
            }
            let term = block.terminator.as_ref()?;
            match term {
                LoweredTerminator::Return { .. }
                | LoweredTerminator::Report { .. }
                | LoweredTerminator::Panic { .. }
                | LoweredTerminator::Unreachable => {
                    scope.stmts.push(Stmt::Terminator { block: block_id });
                    break;
                }
                LoweredTerminator::Jump { target } => {
                    current = target.0;
                }
                LoweredTerminator::Branch {
                    condition,
                    then_block,
                    else_block,
                } => {
                    let merge = self.select_merge(current, stop, loop_stack);
                    let inner_stop = merge.or(stop);
                    let then_scope = self.build_region(then_block.0, inner_stop, loop_stack)?;
                    let else_scope = self.build_region(else_block.0, inner_stop, loop_stack)?;
                    scope.stmts.push(Stmt::If {
                        condition: *condition,
                        then_branch: then_scope,
                        else_branch: else_scope,
                    });
                    if let Some(m) = merge {
                        current = m;
                    } else {
                        break;
                    }
                }
                LoweredTerminator::Switch {
                    scrutinee,
                    cases,
                    default,
                } => {
                    let merge = self.select_merge(current, stop, loop_stack);
                    let inner_stop = merge.or(stop);
                    let mut built_cases = Vec::with_capacity(cases.len());
                    for (case, target) in cases {
                        let arm_scope = self.build_region(target.0, inner_stop, loop_stack)?;
                        built_cases.push((case.clone(), *target, arm_scope));
                    }
                    let built_default = match default {
                        Some(d) => Some(self.build_region(d.0, inner_stop, loop_stack)?),
                        None => None,
                    };
                    scope.stmts.push(Stmt::Switch {
                        block: block_id,
                        scrutinee: *scrutinee,
                        cases: built_cases,
                        default: built_default,
                    });
                    if let Some(m) = merge {
                        current = m;
                    } else {
                        break;
                    }
                }
            }
        }
        Some(scope)
    }

    fn build_loop_body(&mut self, header: usize, loop_stack: &mut Vec<LoopFrame>) -> Option<Scope> {
        if self.emitted[header] {
            return None;
        }
        self.emitted[header] = true;
        let mut scope = self.new_scope();
        let block_id = LoweredBlockId(header);
        let block = self.routine.blocks.get(block_id)?;
        if !block.instructions.is_empty() {
            scope.stmts.push(Stmt::BlockInstrs { block: block_id });
        }
        let term = block.terminator.as_ref()?;
        match term {
            LoweredTerminator::Return { .. }
            | LoweredTerminator::Report { .. }
            | LoweredTerminator::Panic { .. }
            | LoweredTerminator::Unreachable => {
                scope.stmts.push(Stmt::Terminator { block: block_id });
            }
            LoweredTerminator::Jump { target } => {
                let tail = self.build_region(target.0, None, loop_stack)?;
                scope.stmts.extend(tail.stmts);
            }
            LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            } => {
                let merge = self.select_merge(header, None, loop_stack);
                let then_scope = self.build_region(then_block.0, merge, loop_stack)?;
                let else_scope = self.build_region(else_block.0, merge, loop_stack)?;
                scope.stmts.push(Stmt::If {
                    condition: *condition,
                    then_branch: then_scope,
                    else_branch: else_scope,
                });
                if let Some(m) = merge {
                    let tail = self.build_region(m, None, loop_stack)?;
                    scope.stmts.extend(tail.stmts);
                }
            }
            LoweredTerminator::Switch {
                scrutinee,
                cases,
                default,
            } => {
                let merge = self.select_merge(header, None, loop_stack);
                let mut built_cases = Vec::with_capacity(cases.len());
                for (case, target) in cases {
                    let arm_scope = self.build_region(target.0, merge, loop_stack)?;
                    built_cases.push((case.clone(), *target, arm_scope));
                }
                let built_default = match default {
                    Some(d) => Some(self.build_region(d.0, merge, loop_stack)?),
                    None => None,
                };
                scope.stmts.push(Stmt::Switch {
                    block: block_id,
                    scrutinee: *scrutinee,
                    cases: built_cases,
                    default: built_default,
                });
                if let Some(m) = merge {
                    let tail = self.build_region(m, None, loop_stack)?;
                    scope.stmts.extend(tail.stmts);
                }
            }
        }
        Some(scope)
    }

    fn is_valid_merge(
        &self,
        block: usize,
        m: usize,
        stop: Option<usize>,
        loop_stack: &[LoopFrame],
    ) -> bool {
        if Some(m) == stop {
            return false;
        }
        if loop_stack
            .iter()
            .any(|f| f.header == m || f.exit == Some(m))
        {
            return false;
        }
        if !self.cfg.dominates(block, m) {
            return false;
        }
        if let Some(top) = loop_stack.last() {
            if let Some(body) = self.cfg.loop_bodies.get(&top.header) {
                if !body.contains(&m) {
                    return false;
                }
            }
        }
        true
    }

    fn select_merge(
        &self,
        block: usize,
        stop: Option<usize>,
        loop_stack: &[LoopFrame],
    ) -> Option<usize> {
        if let Some(m) = self.cfg.ipdom[block] {
            if self.is_valid_merge(block, m, stop, loop_stack) {
                return Some(m);
            }
        }
        let mut terminating_fallback = None;
        for &m in &self.cfg.idom_children[block] {
            if self.cfg.forward_pred_count[m] < 2 {
                continue;
            }
            if !self.is_valid_merge(block, m, stop, loop_stack) {
                continue;
            }
            if !self.cfg.always_terminates[m] {
                return Some(m);
            }
            if terminating_fallback.is_none() {
                terminating_fallback = Some(m);
            }
        }
        terminating_fallback
    }
}

fn record_place_locals(path: &[LoweredPlaceProj], out: &mut Vec<LoweredLocalId>) {
    for proj in path {
        if let LoweredPlaceProj::Index(idx) = proj {
            out.push(*idx);
        }
    }
}

fn collect_instr_operands(
    instr: &LoweredInstr,
    reads: &mut Vec<LoweredLocalId>,
    writes: &mut Vec<LoweredLocalId>,
) {
    if let Some(res) = instr.result {
        writes.push(res);
    }
    match &instr.kind {
        LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadGlobal { .. }
        | LoweredInstrKind::ProcessorYield
        | LoweredInstrKind::RoutineRef { .. } => {}
        LoweredInstrKind::LoadLocal { local }
        | LoweredInstrKind::CloneLocal { local }
        | LoweredInstrKind::CheckRecoverable { operand: local }
        | LoweredInstrKind::UnwrapRecoverable { operand: local }
        | LoweredInstrKind::ExtractRecoverableError { operand: local }
        | LoweredInstrKind::StoreGlobal { value: local, .. }
        | LoweredInstrKind::AwaitEventual {
            eventual: local, ..
        }
        | LoweredInstrKind::ChannelSender { channel: local }
        | LoweredInstrKind::ChannelReceiver { channel: local }
        | LoweredInstrKind::ChannelReceiveOptional { channel: local }
        | LoweredInstrKind::ChannelTryReceive { channel: local }
        | LoweredInstrKind::ChannelIsClosed { channel: local }
        | LoweredInstrKind::MutexLock { mutex: local }
        | LoweredInstrKind::MutexUnlock { mutex: local }
        | LoweredInstrKind::OptionalHasValue { operand: local }
        | LoweredInstrKind::LengthOf { operand: local }
        | LoweredInstrKind::TypeNameOf { operand: local }
        | LoweredInstrKind::SizeOfValue { operand: local }
        | LoweredInstrKind::ConstructOwned { value: local, .. }
        | LoweredInstrKind::ConsumeOwned { value: local }
        | LoweredInstrKind::ReadBorrow { borrow: local }
        | LoweredInstrKind::ConstructPointer { value: local, .. }
        | LoweredInstrKind::WeakDowngrade { pointer: local, .. }
        | LoweredInstrKind::WeakUpgrade { pointer: local, .. }
        | LoweredInstrKind::DerefPointer { pointer: local, .. }
        | LoweredInstrKind::GiveBackBorrow { borrow: local }
        | LoweredInstrKind::FieldAccess { base: local, .. }
        | LoweredInstrKind::FinalizeEach {
            container: local, ..
        }
        | LoweredInstrKind::Cast { operand: local, .. }
        | LoweredInstrKind::UnwrapShell { operand: local }
        | LoweredInstrKind::UnaryOp { operand: local, .. } => {
            reads.push(*local);
        }
        LoweredInstrKind::DropLocal { local }
        | LoweredInstrKind::InitChannel { channel: local } => {
            reads.push(*local);
            writes.push(*local);
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            writes.push(*local);
            reads.push(*value);
        }
        LoweredInstrKind::StoreField {
            base, path, value, ..
        } => {
            reads.push(*base);
            writes.push(*base);
            record_place_locals(path, reads);
            reads.push(*value);
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            reads.push(*base);
            writes.push(*base);
            record_place_locals(path, reads);
            reads.push(*index);
            reads.push(*value);
        }
        LoweredInstrKind::ContainerMutate {
            base, path, args, ..
        } => {
            reads.push(*base);
            writes.push(*base);
            record_place_locals(path, reads);
            reads.extend(args.iter().copied());
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path } => {
            reads.push(*base);
            record_place_locals(path, reads);
        }
        LoweredInstrKind::Call { args, .. }
        | LoweredInstrKind::SpawnCall { args, .. }
        | LoweredInstrKind::AsyncCall { args, .. }
        | LoweredInstrKind::IntrinsicCall { args, .. }
        | LoweredInstrKind::RuntimeHook { args, .. }
        | LoweredInstrKind::ConstructLinear { elements: args, .. }
        | LoweredInstrKind::ConstructSet { members: args, .. }
        | LoweredInstrKind::ClosureRef { env: args, .. }
        | LoweredInstrKind::ConstraintCall { args, .. } => {
            reads.extend(args.iter().copied());
        }
        LoweredInstrKind::ForeignCall(fc) => {
            reads.extend(fc.args.iter().copied());
        }
        LoweredInstrKind::ChannelSend { channel, value }
        | LoweredInstrKind::StoreMutexValue {
            mutex: channel,
            value,
        }
        | LoweredInstrKind::StoreDeref {
            pointer: channel,
            value,
        }
        | LoweredInstrKind::IndexAccess {
            container: channel,
            index: value,
        }
        | LoweredInstrKind::BinaryOp {
            left: channel,
            right: value,
            ..
        } => {
            reads.push(*channel);
            reads.push(*value);
        }
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            reads.extend(fields.iter().map(|(_, local)| *local));
        }
        LoweredInstrKind::ConstructEntry { payload, .. }
        | LoweredInstrKind::ConstructOptional { value: payload, .. }
        | LoweredInstrKind::ConstructError { value: payload, .. } => {
            if let Some(p) = payload {
                reads.push(*p);
            }
        }
        LoweredInstrKind::ConstructMap { entries, .. } => {
            for (k, v) in entries {
                reads.push(*k);
                reads.push(*v);
            }
        }
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            for tuple in tuples {
                reads.extend(tuple.iter().copied());
            }
        }
        LoweredInstrKind::RelationOp { base, values, .. } => {
            reads.push(*base);
            writes.push(*base);
            reads.extend(values.iter().copied());
        }
        LoweredInstrKind::Query(q) => {
            if let LoweredQueryRelation::Value(local) = &q.relation {
                reads.push(*local);
            }
            reads.extend(q.rel_args.iter().copied());
            reads.extend(q.args.iter().copied());
        }
        LoweredInstrKind::ConstructBorrow { owner, path, .. } => {
            reads.push(*owner);
            writes.push(*owner);
            record_place_locals(path, reads);
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            reads.push(*container);
            reads.push(*start);
            reads.push(*end);
        }
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            reads.push(*callee);
            reads.extend(args.iter().copied());
        }
    }
}

fn collect_scope_blocks_and_ids(
    scope: &Scope,
    scope_ids: &mut BTreeSet<usize>,
    blocks: &mut Vec<LoweredBlockId>,
) {
    scope_ids.insert(scope.id);
    for stmt in &scope.stmts {
        match stmt {
            Stmt::BlockInstrs { block } | Stmt::Terminator { block } => {
                if !blocks.contains(block) {
                    blocks.push(*block);
                }
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                collect_scope_blocks_and_ids(then_branch, scope_ids, blocks);
                collect_scope_blocks_and_ids(else_branch, scope_ids, blocks);
            }
            Stmt::Switch {
                block,
                cases,
                default,
                ..
            } => {
                if !blocks.contains(block) {
                    blocks.push(*block);
                }
                for (_, _, arm) in cases {
                    collect_scope_blocks_and_ids(arm, scope_ids, blocks);
                }
                if let Some(def) = default {
                    collect_scope_blocks_and_ids(def, scope_ids, blocks);
                }
            }
            Stmt::Loop { body, .. } => {
                collect_scope_blocks_and_ids(body, scope_ids, blocks);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
}

fn collect_terminator_locals(
    term: &LoweredTerminator,
    reads: &mut Vec<LoweredLocalId>,
    switch_bindings: &mut Vec<(LoweredBlockId, LoweredLocalId)>,
) {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
        LoweredTerminator::Branch { condition, .. } => reads.push(*condition),
        LoweredTerminator::Switch {
            scrutinee, cases, ..
        } => {
            reads.push(*scrutinee);
            for (case, target) in cases {
                if let LoweredSwitchCase::EntryVariant {
                    payload_binding: Some(binding),
                    ..
                } = case
                {
                    switch_bindings.push((*target, *binding));
                }
            }
        }
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value } => {
            if let Some(v) = value {
                reads.push(*v);
            }
        }
    }
}

fn instr_supports_inline_let(instr: &LoweredInstr) -> bool {
    !matches!(
        instr.kind,
        LoweredInstrKind::ForeignCall(_) | LoweredInstrKind::Query(_)
    )
}

pub(crate) fn local_is_single_block(routine: &LoweredRoutine, target: LoweredLocalId) -> bool {
    let mut touched_block: Option<usize> = None;
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let mut bindings = Vec::new();
    for (block_idx, block) in routine.blocks.iter().enumerate() {
        let mut touches = false;
        for &instr_id in &block.instructions {
            if let Some(instr) = routine.instructions.get(instr_id) {
                reads.clear();
                writes.clear();
                collect_instr_operands(instr, &mut reads, &mut writes);
                if reads.contains(&target) || writes.contains(&target) {
                    touches = true;
                    break;
                }
            }
        }
        if !touches {
            if let Some(term) = &block.terminator {
                reads.clear();
                bindings.clear();
                collect_terminator_locals(term, &mut reads, &mut bindings);
                if reads.contains(&target) || bindings.iter().any(|(_, b)| *b == target) {
                    touches = true;
                }
            }
        }
        if touches {
            match touched_block {
                None => touched_block = Some(block_idx),
                Some(prev) if prev != block_idx => return false,
                _ => {}
            }
        }
    }
    touched_block.is_some()
}

pub(crate) fn compute_block_local_inlines(
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
) -> (
    BTreeMap<LoweredLocalId, LoweredInstrId>,
    BTreeSet<LoweredLocalId>,
) {
    let mut touched: BTreeMap<LoweredLocalId, BTreeSet<usize>> = BTreeMap::new();
    let mut first_def: BTreeMap<LoweredLocalId, Option<(usize, LoweredInstrId)>> = BTreeMap::new();
    let mut write_counts: BTreeMap<LoweredLocalId, usize> = BTreeMap::new();

    let mut locked_mutexes = BTreeSet::new();
    for block in routine.blocks.iter() {
        for &instr_id in &block.instructions {
            if let Some(instr) = routine.instructions.get(instr_id) {
                if let LoweredInstrKind::MutexLock { mutex } = instr.kind {
                    locked_mutexes.insert(mutex);
                }
            }
        }
    }

    for (block_idx, block) in routine.blocks.iter().enumerate() {
        for &instr_id in &block.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            let mut reads = Vec::new();
            let mut writes = Vec::new();
            collect_instr_operands(instr, &mut reads, &mut writes);
            for &local in &reads {
                touched.entry(local).or_default().insert(block_idx);
                first_def.entry(local).or_insert(None);
            }
            for &local in &writes {
                touched.entry(local).or_default().insert(block_idx);
                *write_counts.entry(local).or_default() += 1;
                let is_pure_result = instr.result == Some(local)
                    && !reads.contains(&local)
                    && instr_supports_inline_let(instr);
                first_def.entry(local).or_insert(if is_pure_result {
                    Some((block_idx, instr_id))
                } else {
                    None
                });
            }
        }
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            let mut bindings = Vec::new();
            collect_terminator_locals(term, &mut reads, &mut bindings);
            for local in reads {
                touched.entry(local).or_default().insert(block_idx);
                first_def.entry(local).or_insert(None);
            }
            for (_, binding) in bindings {
                touched.entry(binding).or_default().insert(block_idx);
                *write_counts.entry(binding).or_default() += 1;
                first_def.entry(binding).or_insert(None);
            }
        }
    }

    let mut result = BTreeMap::new();
    let mut direct_borrows = BTreeSet::new();
    for (local_id, local) in routine.locals.iter_with_ids() {
        if routine.params.contains(&local_id)
            || routine.mutex_params.contains(&local_id)
            || locked_mutexes.contains(&local_id)
        {
            continue;
        }
        let Some(type_id) = local.type_id else {
            continue;
        };
        let is_borrowed = matches!(type_table.get(type_id), Some(LoweredType::Borrowed { .. }));
        let Some(blocks) = touched.get(&local_id) else {
            continue;
        };
        if blocks.len() != 1 {
            continue;
        }
        if is_borrowed && write_counts.get(&local_id).copied().unwrap_or(0) != 1 {
            continue;
        }
        if let Some(Some((_, instr_id))) = first_def.get(&local_id) {
            result.insert(local_id, *instr_id);
            if is_borrowed {
                direct_borrows.insert(local_id);
            }
        }
    }
    (result, direct_borrows)
}

fn index_scopes(
    scope: &Scope,
    parent: Option<usize>,
    scope_parent: &mut BTreeMap<usize, Option<usize>>,
    scope_depth: &mut BTreeMap<usize, usize>,
    block_scope: &mut BTreeMap<usize, usize>,
    depth: usize,
) {
    scope_parent.insert(scope.id, parent);
    scope_depth.insert(scope.id, depth);
    for stmt in &scope.stmts {
        match stmt {
            Stmt::BlockInstrs { block } | Stmt::Terminator { block } => {
                block_scope.insert(block.0, scope.id);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                index_scopes(
                    then_branch,
                    Some(scope.id),
                    scope_parent,
                    scope_depth,
                    block_scope,
                    depth + 1,
                );
                index_scopes(
                    else_branch,
                    Some(scope.id),
                    scope_parent,
                    scope_depth,
                    block_scope,
                    depth + 1,
                );
            }
            Stmt::Switch {
                block,
                cases,
                default,
                ..
            } => {
                block_scope.insert(block.0, scope.id);
                for (_, _, arm_scope) in cases {
                    index_scopes(
                        arm_scope,
                        Some(scope.id),
                        scope_parent,
                        scope_depth,
                        block_scope,
                        depth + 1,
                    );
                }
                if let Some(def_scope) = default {
                    index_scopes(
                        def_scope,
                        Some(scope.id),
                        scope_parent,
                        scope_depth,
                        block_scope,
                        depth + 1,
                    );
                }
            }
            Stmt::Loop { body, .. } => {
                index_scopes(
                    body,
                    Some(scope.id),
                    scope_parent,
                    scope_depth,
                    block_scope,
                    depth + 1,
                );
            }
        }
    }
}

fn scope_lca(
    mut a: usize,
    mut b: usize,
    scope_parent: &BTreeMap<usize, Option<usize>>,
    scope_depth: &BTreeMap<usize, usize>,
) -> usize {
    let mut da = scope_depth[&a];
    let mut db = scope_depth[&b];
    while da > db {
        a = scope_parent[&a].expect("parent scope");
        da -= 1;
    }
    while db > da {
        b = scope_parent[&b].expect("parent scope");
        db -= 1;
    }
    while a != b {
        a = scope_parent[&a].expect("parent scope");
        b = scope_parent[&b].expect("parent scope");
    }
    a
}

fn scope_is_ancestor(
    ancestor: usize,
    mut node: usize,
    scope_parent: &BTreeMap<usize, Option<usize>>,
) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        match scope_parent.get(&node).copied().flatten() {
            Some(parent) => node = parent,
            None => return false,
        }
    }
}

fn index_switch_arm_scopes(scope: &Scope, out: &mut BTreeMap<(usize, usize), usize>) {
    for stmt in &scope.stmts {
        match stmt {
            Stmt::BlockInstrs { .. }
            | Stmt::Terminator { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                index_switch_arm_scopes(then_branch, out);
                index_switch_arm_scopes(else_branch, out);
            }
            Stmt::Switch {
                block,
                cases,
                default,
                ..
            } => {
                for (_, target, arm_scope) in cases {
                    out.insert((block.0, target.0), arm_scope.id);
                    index_switch_arm_scopes(arm_scope, out);
                }
                if let Some(def_scope) = default {
                    index_switch_arm_scopes(def_scope, out);
                }
            }
            Stmt::Loop { body, .. } => {
                index_switch_arm_scopes(body, out);
            }
        }
    }
}

fn render_local_type_for_inline(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    local_id: LoweredLocalId,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> BackendResult<String> {
    let local = routine.locals.get(local_id).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("lowered local {:?} is missing", local_id),
        )
    })?;
    if execution == TargetExecution::Freestanding {
        if let Some(LoweredType::Routine(signature)) =
            local.type_id.and_then(|id| type_table.get(id))
        {
            return crate::instructions::portable_callback::inline_type(
                Some(workspace),
                type_table,
                signature,
            );
        }
    }
    match (local.type_id, routine.recoverable_error_type(local_id)) {
        (Some(type_id), Some(error_type)) => Ok(format!(
            "rt::FolRecover<{}, {}>",
            crate::render_rust_type_in_workspace(Some(workspace), type_table, type_id)?,
            crate::types::render_recover_error_type(
                Some(workspace),
                type_table,
                error_type,
                execution,
            )?,
        )),
        (Some(type_id), None) => {
            crate::render_rust_type_in_workspace(Some(workspace), type_table, type_id)
        }
        (None, _) => Ok("_".to_string()),
    }
}

fn full_overwrite_local(instr: &LoweredInstr) -> Option<LoweredLocalId> {
    if let LoweredInstrKind::StoreLocal { local, .. } = instr.kind {
        Some(local)
    } else {
        instr.result
    }
}

fn compute_last_use_moves(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    cfg: &CfgInfo,
    inline_defs: &BTreeMap<LoweredLocalId, LoweredInstrId>,
) -> BTreeMap<LoweredInstrId, BTreeMap<LoweredLocalId, LastUseMoveKind>> {
    let n = cfg.block_count;
    let mut borrowed_owners: BTreeSet<LoweredLocalId> = BTreeSet::new();
    let mut in_any_loop = vec![false; n];
    for body in cfg.loop_bodies.values() {
        for &b in body {
            in_any_loop[b] = true;
        }
    }

    let mut use_set = vec![BTreeSet::new(); n];
    let mut def_set = vec![BTreeSet::new(); n];
    for &b in &cfg.rpo {
        let Some(block) = routine.blocks.get(LoweredBlockId(b)) else {
            continue;
        };
        for &instr_id in &block.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            if let LoweredInstrKind::ConstructBorrow { owner, .. } = instr.kind {
                borrowed_owners.insert(owner);
            }
            let mut reads = Vec::new();
            let mut writes = Vec::new();
            collect_instr_operands(instr, &mut reads, &mut writes);
            for local in reads {
                if !def_set[b].contains(&local) {
                    use_set[b].insert(local);
                }
            }
            if let Some(overwritten) = full_overwrite_local(instr) {
                def_set[b].insert(overwritten);
            }
        }
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            let mut bindings = Vec::new();
            collect_terminator_locals(term, &mut reads, &mut bindings);
            for local in reads {
                if !def_set[b].contains(&local) {
                    use_set[b].insert(local);
                }
            }
        }
    }

    let mut live_in = vec![BTreeSet::new(); n];
    let mut live_out = vec![BTreeSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for &b in cfg.rpo.iter().rev() {
            let mut out_set = BTreeSet::new();
            for &s in &cfg.succs[b] {
                out_set.extend(live_in[s].iter().copied());
            }
            let mut in_set = use_set[b].clone();
            for &v in &out_set {
                if !def_set[b].contains(&v) {
                    in_set.insert(v);
                }
            }
            if out_set != live_out[b] || in_set != live_in[b] {
                live_out[b] = out_set;
                live_in[b] = in_set;
                changed = true;
            }
        }
    }

    let mut hints: BTreeMap<LoweredInstrId, BTreeMap<LoweredLocalId, LastUseMoveKind>> =
        BTreeMap::new();
    for &b in &cfg.rpo {
        let Some(block) = routine.blocks.get(LoweredBlockId(b)) else {
            continue;
        };
        let mut live = live_out[b].clone();
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            let mut bindings = Vec::new();
            collect_terminator_locals(term, &mut reads, &mut bindings);
            for local in reads {
                live.insert(local);
            }
        }
        for &instr_id in block.instructions.iter().rev() {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            if let Some(overwritten) = full_overwrite_local(instr) {
                live.remove(&overwritten);
            }
            let mut reads = Vec::new();
            let mut writes = Vec::new();
            collect_instr_operands(instr, &mut reads, &mut writes);
            let skip_moves = matches!(
                instr.kind,
                LoweredInstrKind::ForeignCall(_)
                    | LoweredInstrKind::DropLocal { .. }
                    | LoweredInstrKind::FinalizeEach { .. }
                    | LoweredInstrKind::GiveBackBorrow { .. }
                    | LoweredInstrKind::ClosureRef { .. }
            );
            if !skip_moves {
                let mut counts: BTreeMap<LoweredLocalId, usize> = BTreeMap::new();
                for &op in &reads {
                    *counts.entry(op).or_insert(0) += 1;
                }
                for (op, count) in counts {
                    if count != 1
                        || live.contains(&op)
                        || borrowed_owners.contains(&op)
                        || routine.mutex_params.contains(&op)
                        || routine.recoverable_error_type(op).is_some()
                    {
                        continue;
                    }
                    let Some(op_ty) = routine.locals.get(op).and_then(|l| l.type_id) else {
                        continue;
                    };
                    if type_table.moves_on_transfer(op_ty)
                        || crate::types::type_is_copy(Some(workspace), type_table, op_ty)
                        || matches!(
                            type_table.get(op_ty),
                            Some(
                                LoweredType::Borrowed { .. }
                                    | LoweredType::ForeignHandle { .. }
                                    | LoweredType::Routine(_)
                                    | LoweredType::GenericParameter { .. }
                            )
                        )
                    {
                        continue;
                    }
                    let kind = if inline_defs.contains_key(&op) {
                        Some(LastUseMoveKind::DirectMove)
                    } else if !routine.params.contains(&op)
                        && !crate::types::type_transitively_contains_routine(
                            workspace, type_table, op_ty,
                        )
                        && !crate::types::type_transitively_contains_underivable_array(
                            workspace, type_table, op_ty,
                        )
                    {
                        Some(LastUseMoveKind::MemTake)
                    } else if routine.params.contains(&op) && !in_any_loop[b] {
                        Some(LastUseMoveKind::DirectMove)
                    } else {
                        None
                    };
                    if let Some(kind) = kind {
                        hints.entry(instr_id).or_default().insert(op, kind);
                    }
                }
            }
            for op in reads {
                live.insert(op);
            }
        }
    }
    hints
}

#[derive(Debug, Clone, Copy)]
enum OptionIfLetMode {
    Borrowed,
    MoveOwned,
    CopyOwned,
    CloneOwned,
}

#[derive(Debug, Clone)]
struct OptionIfLet {
    opt_local: LoweredLocalId,
    unwrap_instr_id: LoweredInstrId,
    mode: OptionIfLetMode,
}

#[allow(clippy::too_many_arguments)]
fn collect_option_if_lets(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    scope: &Scope,
    touched: &BTreeMap<LoweredLocalId, BTreeSet<usize>>,
    skip_instrs: &mut BTreeSet<LoweredInstrId>,
    omitted_locals: &mut BTreeSet<LoweredLocalId>,
    option_if_lets: &mut BTreeMap<(usize, usize), OptionIfLet>,
    unwrap_overrides: &mut BTreeMap<LoweredInstrId, (String, bool)>,
) {
    for (idx, stmt) in scope.stmts.iter().enumerate() {
        match stmt {
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if idx > 0 {
                    if let Stmt::BlockInstrs { block: pred_blk } = scope.stmts[idx - 1] {
                        try_match_option_if_let(
                            workspace,
                            routine,
                            type_table,
                            scope.id,
                            idx,
                            pred_blk,
                            *condition,
                            then_branch,
                            touched,
                            skip_instrs,
                            omitted_locals,
                            option_if_lets,
                            unwrap_overrides,
                        );
                    }
                }
                collect_option_if_lets(
                    workspace,
                    routine,
                    type_table,
                    then_branch,
                    touched,
                    skip_instrs,
                    omitted_locals,
                    option_if_lets,
                    unwrap_overrides,
                );
                collect_option_if_lets(
                    workspace,
                    routine,
                    type_table,
                    else_branch,
                    touched,
                    skip_instrs,
                    omitted_locals,
                    option_if_lets,
                    unwrap_overrides,
                );
            }
            Stmt::Switch { cases, default, .. } => {
                for (_, _, arm) in cases {
                    collect_option_if_lets(
                        workspace,
                        routine,
                        type_table,
                        arm,
                        touched,
                        skip_instrs,
                        omitted_locals,
                        option_if_lets,
                        unwrap_overrides,
                    );
                }
                if let Some(def) = default {
                    collect_option_if_lets(
                        workspace,
                        routine,
                        type_table,
                        def,
                        touched,
                        skip_instrs,
                        omitted_locals,
                        option_if_lets,
                        unwrap_overrides,
                    );
                }
            }
            Stmt::Loop { body, .. } => {
                collect_option_if_lets(
                    workspace,
                    routine,
                    type_table,
                    body,
                    touched,
                    skip_instrs,
                    omitted_locals,
                    option_if_lets,
                    unwrap_overrides,
                );
            }
            Stmt::BlockInstrs { .. }
            | Stmt::Terminator { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_match_option_if_let(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    scope_id: usize,
    if_stmt_idx: usize,
    pred_blk: LoweredBlockId,
    condition: LoweredLocalId,
    then_branch: &Scope,
    touched: &BTreeMap<LoweredLocalId, BTreeSet<usize>>,
    skip_instrs: &mut BTreeSet<LoweredInstrId>,
    omitted_locals: &mut BTreeSet<LoweredLocalId>,
    option_if_lets: &mut BTreeMap<(usize, usize), OptionIfLet>,
    unwrap_overrides: &mut BTreeMap<LoweredInstrId, (String, bool)>,
) {
    if routine.params.contains(&condition) {
        return;
    }
    let Some(cond_blocks) = touched.get(&condition) else {
        return;
    };
    if cond_blocks.len() != 1 || !cond_blocks.contains(&pred_blk.0) {
        return;
    }
    let Some(pred) = routine.blocks.get(pred_blk) else {
        return;
    };
    let Some(&has_instr_id) = pred.instructions.last() else {
        return;
    };
    let Some(has_instr) = routine.instructions.get(has_instr_id) else {
        return;
    };
    let LoweredInstrKind::OptionalHasValue { operand: opt_local } = has_instr.kind else {
        return;
    };
    if has_instr.result != Some(condition) {
        return;
    }
    for &other_id in &pred.instructions[..pred.instructions.len() - 1] {
        let Some(other) = routine.instructions.get(other_id) else {
            return;
        };
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        collect_instr_operands(other, &mut reads, &mut writes);
        if reads.contains(&condition) || writes.contains(&condition) {
            return;
        }
    }
    let Some(opt_ty_id) = routine.locals.get(opt_local).and_then(|l| l.type_id) else {
        return;
    };
    let mode = match type_table.get(opt_ty_id) {
        Some(LoweredType::Borrowed { inner, .. })
            if matches!(type_table.get(*inner), Some(LoweredType::Optional { .. })) =>
        {
            OptionIfLetMode::Borrowed
        }
        Some(LoweredType::Optional { .. }) => {
            if type_table.moves_on_transfer(opt_ty_id) {
                OptionIfLetMode::MoveOwned
            } else if crate::types::type_is_copy(Some(workspace), type_table, opt_ty_id) {
                OptionIfLetMode::CopyOwned
            } else {
                OptionIfLetMode::CloneOwned
            }
        }
        _ => return,
    };
    let Some(Stmt::BlockInstrs { block: then_blk }) = then_branch.stmts.first() else {
        return;
    };
    let Some(then_block) = routine.blocks.get(*then_blk) else {
        return;
    };
    let Some(&unwrap_instr_id) = then_block.instructions.first() else {
        return;
    };
    let Some(unwrap_instr) = routine.instructions.get(unwrap_instr_id) else {
        return;
    };
    let LoweredInstrKind::UnwrapShell { operand } = unwrap_instr.kind else {
        return;
    };
    if operand != opt_local || unwrap_instr.result.is_none() {
        return;
    }
    skip_instrs.insert(has_instr_id);
    omitted_locals.insert(condition);
    option_if_lets.insert(
        (scope_id, if_stmt_idx),
        OptionIfLet {
            opt_local,
            unwrap_instr_id,
            mode,
        },
    );
    unwrap_overrides.insert(
        unwrap_instr_id,
        (
            format!("__fol_opt_val_{}", unwrap_instr_id.0),
            matches!(mode, OptionIfLetMode::CloneOwned),
        ),
    );
}

#[allow(clippy::too_many_arguments)]
fn collect_direct_report_forwards(
    workspace: &LoweredWorkspace,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    cfg: &CfgInfo,
    touched: &BTreeMap<LoweredLocalId, BTreeSet<usize>>,
    skip_instrs: &mut BTreeSet<LoweredInstrId>,
    omitted_locals: &mut BTreeSet<LoweredLocalId>,
    direct_report_forwards: &mut BTreeMap<LoweredBlockId, LoweredLocalId>,
) {
    let Ok(Some(routine_err_ty)) = routine_error_type(type_table, routine) else {
        return;
    };
    if !crate::types::should_box_recover_error(
        Some(workspace),
        type_table,
        routine_err_ty,
        execution,
    ) {
        return;
    }
    for &b in &cfg.rpo {
        let block_id = LoweredBlockId(b);
        let Some(block) = routine.blocks.get(block_id) else {
            continue;
        };
        let Some(LoweredTerminator::Report {
            value: Some(err_local),
        }) = block.terminator
        else {
            continue;
        };
        if routine.params.contains(&err_local) {
            continue;
        }
        if touched
            .get(&err_local)
            .is_none_or(|blocks| blocks.len() != 1 || !blocks.contains(&b))
        {
            continue;
        }
        let n = block.instructions.len();
        if n == 0 {
            continue;
        }
        let last_id = block.instructions[n - 1];
        if skip_instrs.contains(&last_id) {
            continue;
        }
        let Some(last_instr) = routine.instructions.get(last_id) else {
            continue;
        };
        if last_instr.result != Some(err_local) {
            continue;
        }
        let matched = match last_instr.kind {
            LoweredInstrKind::ExtractRecoverableError { operand }
                if routine.recoverable_error_type(operand) == Some(routine_err_ty) =>
            {
                let mut used_earlier = false;
                for &other_id in &block.instructions[..n - 1] {
                    if let Some(other) = routine.instructions.get(other_id) {
                        let mut r = Vec::new();
                        let mut w = Vec::new();
                        collect_instr_operands(other, &mut r, &mut w);
                        if r.contains(&err_local) || w.contains(&err_local) {
                            used_earlier = true;
                            break;
                        }
                    }
                }
                if !used_earlier {
                    Some((operand, vec![last_id], vec![err_local]))
                } else {
                    None
                }
            }
            LoweredInstrKind::LoadLocal { local: mid } if n >= 2 => {
                let prev_id = block.instructions[n - 2];
                if skip_instrs.contains(&prev_id) || routine.params.contains(&mid) {
                    None
                } else if touched
                    .get(&mid)
                    .is_some_and(|blocks| blocks.len() == 1 && blocks.contains(&b))
                {
                    match routine.instructions.get(prev_id) {
                        Some(prev_instr)
                            if prev_instr.result == Some(mid)
                                && matches!(
                                    prev_instr.kind,
                                    LoweredInstrKind::ExtractRecoverableError { operand }
                                    if routine.recoverable_error_type(operand) == Some(routine_err_ty)
                                ) =>
                        {
                            let LoweredInstrKind::ExtractRecoverableError { operand } =
                                prev_instr.kind
                            else {
                                unreachable!()
                            };
                            let mut used_earlier = false;
                            for &other_id in &block.instructions[..n - 2] {
                                if let Some(other) = routine.instructions.get(other_id) {
                                    let mut r = Vec::new();
                                    let mut w = Vec::new();
                                    collect_instr_operands(other, &mut r, &mut w);
                                    if r.contains(&mid)
                                        || w.contains(&mid)
                                        || r.contains(&err_local)
                                        || w.contains(&err_local)
                                    {
                                        used_earlier = true;
                                        break;
                                    }
                                }
                            }
                            if !used_earlier {
                                Some((operand, vec![prev_id, last_id], vec![mid, err_local]))
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some((rec_local, skipped, omitted)) = matched {
            skip_instrs.extend(skipped);
            omitted_locals.extend(omitted);
            direct_report_forwards.insert(block_id, rec_local);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_store_collapses(
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    cfg: &CfgInfo,
    inline_defs: &BTreeMap<LoweredLocalId, LoweredInstrId>,
    direct_borrows: &BTreeSet<LoweredLocalId>,
    locked_mutexes: &BTreeSet<LoweredLocalId>,
    unwrap_overrides: &BTreeMap<LoweredInstrId, (String, bool)>,
    skip_instrs: &mut BTreeSet<LoweredInstrId>,
    store_collapses: &mut BTreeMap<LoweredInstrId, LoweredLocalId>,
) {
    for &b in &cfg.rpo {
        let Some(block) = routine.blocks.get(LoweredBlockId(b)) else {
            continue;
        };
        let len = block.instructions.len();
        if len < 2 {
            continue;
        }
        let mut k = 0;
        while k + 1 < len {
            let prod_id = block.instructions[k];
            let store_id = block.instructions[k + 1];
            k += 1;
            if skip_instrs.contains(&prod_id)
                || skip_instrs.contains(&store_id)
                || unwrap_overrides.contains_key(&prod_id)
            {
                continue;
            }
            let (Some(prod), Some(store)) = (
                routine.instructions.get(prod_id),
                routine.instructions.get(store_id),
            ) else {
                continue;
            };
            let Some(tmp) = prod.result else {
                continue;
            };
            if inline_defs.get(&tmp) != Some(&prod_id) || direct_borrows.contains(&tmp) {
                continue;
            }
            let LoweredInstrKind::StoreLocal { local: dest, value } = store.kind else {
                continue;
            };
            if store.result.is_some() || value != tmp || dest == tmp {
                continue;
            }
            if routine.mutex_params.contains(&dest)
                || locked_mutexes.contains(&dest)
                || inline_defs.contains_key(&dest)
            {
                continue;
            }
            let tmp_ty = routine.locals.get(tmp).and_then(|l| l.type_id);
            let dest_ty = routine.locals.get(dest).and_then(|l| l.type_id);
            if tmp_ty.is_none()
                || tmp_ty != dest_ty
                || routine.recoverable_error_type(tmp) != routine.recoverable_error_type(dest)
            {
                continue;
            }
            if dest_ty
                .and_then(|ty| type_table.get(ty))
                .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }))
            {
                continue;
            }
            // Confirm `tmp` is never referenced again after `store_id` in this block.
            let mut used_later = false;
            for &after_id in &block.instructions[k + 1..] {
                if let Some(after_instr) = routine.instructions.get(after_id) {
                    let mut r = Vec::new();
                    let mut w = Vec::new();
                    collect_instr_operands(after_instr, &mut r, &mut w);
                    if r.contains(&tmp) || w.contains(&tmp) {
                        used_later = true;
                        break;
                    }
                }
            }
            if !used_later {
                if let Some(term) = &block.terminator {
                    let mut r = Vec::new();
                    let mut b = Vec::new();
                    collect_terminator_locals(term, &mut r, &mut b);
                    if r.contains(&tmp) || b.iter().any(|(_, l)| *l == tmp) {
                        used_later = true;
                    }
                }
            }
            if used_later {
                continue;
            }
            store_collapses.insert(prod_id, dest);
            skip_instrs.insert(store_id);
            k += 1;
        }
    }
}

#[cfg(test)]
pub(crate) fn try_render_structured_routine(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    extra_top_decls: &[String],
) -> BackendResult<Option<String>> {
    let mut cache = crate::types::TypeRenderCache::for_trait_flags();
    try_render_structured_routine_with_cache(
        workspace,
        package_identity,
        routine,
        type_table,
        execution,
        extra_top_decls,
        &mut cache,
    )
}

pub(crate) fn try_render_structured_routine_with_cache(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    extra_top_decls: &[String],
    type_cache: &mut crate::types::TypeRenderCache,
) -> BackendResult<Option<String>> {
    let Some(cfg) = analyze_cfg(routine) else {
        return Ok(None);
    };
    let mut builder = Builder {
        routine,
        cfg: &cfg,
        next_scope_id: 0,
        emitted: vec![false; cfg.block_count],
    };
    let mut loop_stack = Vec::new();
    let Some(root_scope) = builder.build_region(routine.entry_block.0, None, &mut loop_stack)
    else {
        return Ok(None);
    };
    for &b in &cfg.rpo {
        if !builder.emitted[b] {
            return Ok(None);
        }
    }

    let mut scope_parent = BTreeMap::new();
    let mut scope_depth = BTreeMap::new();
    let mut block_scope = BTreeMap::new();
    index_scopes(
        &root_scope,
        None,
        &mut scope_parent,
        &mut scope_depth,
        &mut block_scope,
        0,
    );

    let mut switch_arm_scopes = BTreeMap::new();
    index_switch_arm_scopes(&root_scope, &mut switch_arm_scopes);

    let (inline_defs, direct_borrows) = compute_block_local_inlines(routine, type_table);
    let mut touched: BTreeMap<LoweredLocalId, BTreeSet<usize>> = BTreeMap::new();
    let mut non_binding_touched: BTreeMap<LoweredLocalId, BTreeSet<usize>> = BTreeMap::new();
    let mut switch_binding_sites: BTreeMap<LoweredLocalId, Vec<(usize, usize)>> = BTreeMap::new();
    for &b in &cfg.rpo {
        let Some(block) = routine.blocks.get(LoweredBlockId(b)) else {
            continue;
        };
        for &instr_id in &block.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                continue;
            };
            let mut reads = Vec::new();
            let mut writes = Vec::new();
            collect_instr_operands(instr, &mut reads, &mut writes);
            for local in reads.into_iter().chain(writes) {
                touched.entry(local).or_default().insert(b);
                non_binding_touched.entry(local).or_default().insert(b);
            }
        }
        if let Some(term) = &block.terminator {
            let mut reads = Vec::new();
            let mut bindings = Vec::new();
            collect_terminator_locals(term, &mut reads, &mut bindings);
            for local in reads {
                touched.entry(local).or_default().insert(b);
                non_binding_touched.entry(local).or_default().insert(b);
            }
            for (target, binding) in bindings {
                touched.entry(binding).or_default().insert(b);
                switch_binding_sites
                    .entry(binding)
                    .or_default()
                    .push((b, target.0));
            }
        }
    }

    let mut arm_local_bindings: BTreeSet<LoweredLocalId> = BTreeSet::new();
    for (&binding, sites) in &switch_binding_sites {
        if routine.params.contains(&binding)
            || routine.mutex_params.contains(&binding)
            || inline_defs.contains_key(&binding)
            || sites.len() != 1
        {
            continue;
        }
        let is_borrowed = routine
            .locals
            .get(binding)
            .and_then(|l| l.type_id)
            .and_then(|ty| type_table.get(ty))
            .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }));
        if is_borrowed {
            continue;
        }
        let (switch_blk, target_blk) = sites[0];
        let Some(&arm_scope_id) = switch_arm_scopes.get(&(switch_blk, target_blk)) else {
            continue;
        };
        let all_in_arm = non_binding_touched.get(&binding).is_none_or(|blocks| {
            blocks.iter().all(|&b| {
                block_scope
                    .get(&b)
                    .is_some_and(|&s| scope_is_ancestor(arm_scope_id, s, &scope_parent))
            })
        });
        if all_in_arm {
            arm_local_bindings.insert(binding);
        }
    }

    let mut locked_mutexes = BTreeSet::new();
    for &b in &cfg.rpo {
        if let Some(block) = routine.blocks.get(LoweredBlockId(b)) {
            for &instr_id in &block.instructions {
                if let Some(instr) = routine.instructions.get(instr_id) {
                    if let LoweredInstrKind::MutexLock { mutex } = instr.kind {
                        locked_mutexes.insert(mutex);
                    }
                }
            }
        }
    }

    let mut skip_instrs: BTreeSet<LoweredInstrId> = BTreeSet::new();
    let mut omitted_locals: BTreeSet<LoweredLocalId> = BTreeSet::new();
    let mut option_if_lets: BTreeMap<(usize, usize), OptionIfLet> = BTreeMap::new();
    let mut unwrap_overrides: BTreeMap<LoweredInstrId, (String, bool)> = BTreeMap::new();
    collect_option_if_lets(
        workspace,
        routine,
        type_table,
        &root_scope,
        &touched,
        &mut skip_instrs,
        &mut omitted_locals,
        &mut option_if_lets,
        &mut unwrap_overrides,
    );
    let mut direct_report_forwards: BTreeMap<LoweredBlockId, LoweredLocalId> = BTreeMap::new();
    collect_direct_report_forwards(
        workspace,
        routine,
        type_table,
        execution,
        &cfg,
        &touched,
        &mut skip_instrs,
        &mut omitted_locals,
        &mut direct_report_forwards,
    );
    let mut store_collapses: BTreeMap<LoweredInstrId, LoweredLocalId> = BTreeMap::new();
    collect_store_collapses(
        routine,
        type_table,
        &cfg,
        &inline_defs,
        &direct_borrows,
        &locked_mutexes,
        &unwrap_overrides,
        &mut skip_instrs,
        &mut store_collapses,
    );

    // Place every non-inline, non-parameter local at its lowest common lexical scope.
    let mut scope_decls: BTreeMap<usize, Vec<LoweredLocalId>> = BTreeMap::new();
    for (local_id, _) in routine.locals.iter_with_ids() {
        if routine.params.contains(&local_id)
            || inline_defs.contains_key(&local_id)
            || arm_local_bindings.contains(&local_id)
            || omitted_locals.contains(&local_id)
        {
            continue;
        }
        if routine.mutex_params.contains(&local_id) || locked_mutexes.contains(&local_id) {
            scope_decls.entry(root_scope.id).or_default().push(local_id);
            continue;
        }
        let Some(blocks) = touched.get(&local_id) else {
            continue;
        };
        let mut target_scope: Option<usize> = None;
        for &b in blocks {
            let Some(&s) = block_scope.get(&b) else {
                target_scope = Some(root_scope.id);
                break;
            };
            target_scope = Some(match target_scope {
                None => s,
                Some(cur) => scope_lca(cur, s, &scope_parent, &scope_depth),
            });
        }
        let dest = target_scope.unwrap_or(root_scope.id);
        scope_decls.entry(dest).or_default().push(local_id);
    }

    let last_use_moves = compute_last_use_moves(workspace, routine, type_table, &cfg, &inline_defs);
    let single_block_locals: BTreeSet<LoweredLocalId> = touched
        .iter()
        .filter(|(_, blocks)| blocks.len() == 1)
        .map(|(local_id, _)| *local_id)
        .collect();

    let mut out = String::new();
    let ctx = EmitCtx {
        workspace,
        package_identity,
        routine,
        type_table,
        execution,
        inline_defs: &inline_defs,
        arm_local_bindings: &arm_local_bindings,
        scope_decls: &scope_decls,
        last_use_moves: &last_use_moves,
        single_block_locals: &single_block_locals,
        skip_instrs: &skip_instrs,
        option_if_lets: &option_if_lets,
        unwrap_overrides: &unwrap_overrides,
        direct_report_forwards: &direct_report_forwards,
        store_collapses: &store_collapses,
        extra_root_decls: extra_top_decls,
        root_scope_id: root_scope.id,
        type_cache: std::cell::RefCell::new(type_cache),
    };
    let _direct_borrows_guard = with_direct_borrows(&direct_borrows);
    ctx.emit_scope(&root_scope, 1, &mut out)?;
    Ok(Some(out))
}

struct EmitCtx<'a> {
    workspace: &'a LoweredWorkspace,
    package_identity: &'a PackageIdentity,
    routine: &'a LoweredRoutine,
    type_table: &'a LoweredTypeTable,
    execution: TargetExecution,
    inline_defs: &'a BTreeMap<LoweredLocalId, LoweredInstrId>,
    arm_local_bindings: &'a BTreeSet<LoweredLocalId>,
    scope_decls: &'a BTreeMap<usize, Vec<LoweredLocalId>>,
    last_use_moves: &'a BTreeMap<LoweredInstrId, BTreeMap<LoweredLocalId, LastUseMoveKind>>,
    single_block_locals: &'a BTreeSet<LoweredLocalId>,
    skip_instrs: &'a BTreeSet<LoweredInstrId>,
    option_if_lets: &'a BTreeMap<(usize, usize), OptionIfLet>,
    unwrap_overrides: &'a BTreeMap<LoweredInstrId, (String, bool)>,
    direct_report_forwards: &'a BTreeMap<LoweredBlockId, LoweredLocalId>,
    store_collapses: &'a BTreeMap<LoweredInstrId, LoweredLocalId>,
    extra_root_decls: &'a [String],
    root_scope_id: usize,
    type_cache: std::cell::RefCell<&'a mut crate::types::TypeRenderCache>,
}

impl<'a> EmitCtx<'a> {
    fn is_definitely_initialized_in_scope(
        &self,
        scope: &Scope,
        local_id: LoweredLocalId,
        local: &fol_lower::LoweredLocal,
    ) -> bool {
        if self.execution == TargetExecution::Freestanding
            || self.routine.mutex_params.contains(&local_id)
        {
            return false;
        }
        let Some(type_id) = local.type_id else {
            return false;
        };
        if matches!(
            self.type_table.get(type_id),
            Some(LoweredType::Borrowed { .. })
        ) {
            return false;
        }
        if crate::types::type_is_copy(Some(self.workspace), self.type_table, type_id) {
            return false;
        }
        let Some(Stmt::BlockInstrs { block }) = scope.stmts.first() else {
            return false;
        };
        let Some(blk) = self.routine.blocks.get(*block) else {
            return false;
        };
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        for &instr_id in &blk.instructions {
            if self.skip_instrs.contains(&instr_id) {
                continue;
            }
            let Some(instr) = self.routine.instructions.get(instr_id) else {
                continue;
            };
            if self.unwrap_overrides.contains_key(&instr_id) {
                if instr.result == Some(local_id) {
                    return true;
                }
                continue;
            }
            reads.clear();
            writes.clear();
            collect_instr_operands(instr, &mut reads, &mut writes);
            if reads.contains(&local_id) {
                return false;
            }
            let full_assign = (instr.result == Some(local_id) && instr_supports_inline_let(instr))
                || (self.store_collapses.get(&instr_id) == Some(&local_id)
                    && instr_supports_inline_let(instr))
                || matches!(
                    instr.kind,
                    LoweredInstrKind::StoreLocal { local: target, .. } if target == local_id
                );
            if full_assign {
                return true;
            }
            if writes.contains(&local_id) {
                return false;
            }
        }
        false
    }

    fn emit_scope(&self, scope: &Scope, indent: usize, out: &mut String) -> BackendResult<()> {
        let pad = "    ".repeat(indent);
        if let Some(locals) = self.scope_decls.get(&scope.id) {
            for &local_id in locals {
                let local = self.routine.locals.get(local_id).ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("lowered local {:?} is missing", local_id),
                    )
                })?;
                let defer_init = self.is_definitely_initialized_in_scope(scope, local_id, local);
                let decl = crate::signatures::render_local_declaration_with_indent_opt_init(
                    self.workspace,
                    self.package_identity,
                    self.routine,
                    local_id,
                    local,
                    self.type_table,
                    self.execution,
                    &pad,
                    defer_init,
                )?;
                out.push_str(&decl);
                out.push('\n');
            }
        }
        if scope.id == self.root_scope_id {
            for decl in self.extra_root_decls {
                if !decl.is_empty() {
                    out.push_str(decl);
                    out.push('\n');
                }
            }
        }
        for (stmt_idx, stmt) in scope.stmts.iter().enumerate() {
            match stmt {
                Stmt::BlockInstrs { block } => {
                    let blk = self.routine.blocks.get(*block).ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("lowered block {:?} is missing", block),
                        )
                    })?;
                    for &instr_id in &blk.instructions {
                        if self.skip_instrs.contains(&instr_id) {
                            continue;
                        }
                        let instr = self.routine.instructions.get(instr_id).ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("lowered instruction {:?} is missing", instr_id),
                            )
                        })?;
                        if let Some((bind_name, needs_clone)) = self.unwrap_overrides.get(&instr_id)
                        {
                            let Some(res_id) = instr.result else {
                                continue;
                            };
                            let res_name =
                                render_local_name(self.package_identity, self.routine, res_id)?;
                            let rhs = if *needs_clone {
                                format!("{bind_name}.clone()")
                            } else {
                                bind_name.clone()
                            };
                            if self.inline_defs.get(&res_id) == Some(&instr_id)
                                && !is_optional_borrow_slot(self.type_table, self.routine, res_id)
                            {
                                let ty = render_local_type_for_inline(
                                    self.workspace,
                                    self.routine,
                                    res_id,
                                    self.type_table,
                                    self.execution,
                                )?;
                                out.push_str(&format!("{pad}let mut {res_name}: {ty} = {rhs};\n"));
                            } else {
                                let assign = render_result_assignment(
                                    self.type_table,
                                    self.routine,
                                    res_id,
                                    &res_name,
                                    &rhs,
                                );
                                out.push_str(&format!("{pad}{assign}\n"));
                            }
                            continue;
                        }
                        let rendered = render_core_instruction_for_execution_with_cache(
                            Some(self.workspace),
                            self.package_identity,
                            self.type_table,
                            self.routine,
                            instr,
                            self.execution,
                            self.last_use_moves.get(&instr_id),
                            Some(&mut *self.type_cache.borrow_mut()),
                        )?;
                        if let Some(res_id) = instr.result {
                            if let Some(&dest_id) = self.store_collapses.get(&instr_id) {
                                let res_name =
                                    render_local_name(self.package_identity, self.routine, res_id)?;
                                let prefix = format!("{res_name} = ");
                                if let Some(rhs) = rendered.strip_prefix(&prefix) {
                                    let dest_name = render_local_name(
                                        self.package_identity,
                                        self.routine,
                                        dest_id,
                                    )?;
                                    out.push_str(&format!("{pad}{dest_name} = {rhs}\n"));
                                    continue;
                                }
                            }
                            if self.inline_defs.get(&res_id) == Some(&instr_id)
                                && !is_optional_borrow_slot(self.type_table, self.routine, res_id)
                            {
                                let name =
                                    render_local_name(self.package_identity, self.routine, res_id)?;
                                let prefix = format!("{name} = ");
                                if let Some(rhs) = rendered.strip_prefix(&prefix) {
                                    let ty = render_local_type_for_inline(
                                        self.workspace,
                                        self.routine,
                                        res_id,
                                        self.type_table,
                                        self.execution,
                                    )?;
                                    out.push_str(&format!("{pad}let mut {name}: {ty} = {rhs}\n"));
                                    continue;
                                }
                            }
                        }
                        out.push_str(&pad);
                        out.push_str(&rendered);
                        out.push('\n');
                    }
                }
                Stmt::Terminator { block } => {
                    if let Some(&rec_local) = self.direct_report_forwards.get(block) {
                        let rec_name =
                            render_local_name(self.package_identity, self.routine, rec_local)?;
                        let mem = match self.execution {
                            TargetExecution::Hosted => "std::mem",
                            TargetExecution::Freestanding | TargetExecution::BrowserWasm => {
                                "core::mem"
                            }
                        };
                        out.push_str(&format!(
                            "{pad}return rt::FolRecover::err({mem}::take(&mut {rec_name}).into_error().expect(\"extract of recoverable error failed: result contains a value\"));\n"
                        ));
                        continue;
                    }
                    let term = self
                        .routine
                        .blocks
                        .get(*block)
                        .and_then(|blk| blk.terminator.as_ref())
                        .ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("lowered block {:?} is missing a terminator", block),
                            )
                        })?;
                    let rendered = render_terminator_for_execution(
                        Some(self.workspace),
                        self.package_identity,
                        self.type_table,
                        self.routine,
                        term,
                        self.execution,
                    )?;
                    out.push_str(&pad);
                    out.push_str(&rendered);
                    out.push('\n');
                }
                Stmt::Break(header) => {
                    out.push_str(&format!("{pad}break 'blk_{header};\n"));
                }
                Stmt::Continue(header) => {
                    out.push_str(&format!("{pad}continue 'blk_{header};\n"));
                }
                Stmt::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    let then_empty = then_branch.stmts.is_empty()
                        && self.scope_decls.get(&then_branch.id).is_none();
                    let else_empty = else_branch.stmts.is_empty()
                        && self.scope_decls.get(&else_branch.id).is_none();
                    if let Some(opt_if) = self.option_if_lets.get(&(scope.id, stmt_idx)) {
                        let bind = format!("__fol_opt_val_{}", opt_if.unwrap_instr_id.0);
                        let mem = match self.execution {
                            TargetExecution::Hosted => "std::mem",
                            TargetExecution::Freestanding | TargetExecution::BrowserWasm => {
                                "core::mem"
                            }
                        };
                        let header = match opt_if.mode {
                            OptionIfLetMode::Borrowed => {
                                let op = render_borrow_or_local_name(
                                    self.type_table,
                                    self.package_identity,
                                    self.routine,
                                    opt_if.opt_local,
                                )?;
                                format!("if let rt::FolOption::Some({bind}) = ({op}).as_ref()")
                            }
                            OptionIfLetMode::MoveOwned => {
                                let op = render_local_name(
                                    self.package_identity,
                                    self.routine,
                                    opt_if.opt_local,
                                )?;
                                format!(
                                    "if let rt::FolOption::Some({bind}) = {mem}::take(&mut {op})"
                                )
                            }
                            OptionIfLetMode::CopyOwned => {
                                let op = render_local_name(
                                    self.package_identity,
                                    self.routine,
                                    opt_if.opt_local,
                                )?;
                                format!("if let rt::FolOption::Some({bind}) = {op}")
                            }
                            OptionIfLetMode::CloneOwned => {
                                let op = render_local_name(
                                    self.package_identity,
                                    self.routine,
                                    opt_if.opt_local,
                                )?;
                                format!("if let rt::FolOption::Some(ref {bind}) = {op}")
                            }
                        };
                        out.push_str(&format!("{pad}{header} {{\n"));
                        self.emit_scope(then_branch, indent + 1, out)?;
                        if !else_empty {
                            out.push_str(&format!("{pad}}} else {{\n"));
                            self.emit_scope(else_branch, indent + 1, out)?;
                        }
                        out.push_str(&format!("{pad}}}\n"));
                        continue;
                    }
                    let cond = render_local_name(self.package_identity, self.routine, *condition)?;
                    if then_empty && else_empty {
                        continue;
                    }
                    if then_empty {
                        out.push_str(&format!("{pad}if !({cond}) {{\n"));
                        self.emit_scope(else_branch, indent + 1, out)?;
                        out.push_str(&format!("{pad}}}\n"));
                    } else if else_empty {
                        out.push_str(&format!("{pad}if {cond} {{\n"));
                        self.emit_scope(then_branch, indent + 1, out)?;
                        out.push_str(&format!("{pad}}}\n"));
                    } else {
                        out.push_str(&format!("{pad}if {cond} {{\n"));
                        self.emit_scope(then_branch, indent + 1, out)?;
                        out.push_str(&format!("{pad}}} else {{\n"));
                        self.emit_scope(else_branch, indent + 1, out)?;
                        out.push_str(&format!("{pad}}}\n"));
                    }
                }
                Stmt::Switch {
                    scrutinee,
                    cases,
                    default,
                    ..
                } => {
                    self.emit_switch(*scrutinee, cases, default.as_ref(), indent, out)?;
                }
                Stmt::Loop { header, body } => {
                    let hoistable = self.find_hoistable_loop_slices(body);
                    if hoistable.is_empty() {
                        out.push_str(&format!("{pad}'blk_{header}: loop {{\n"));
                        self.emit_scope(body, indent + 1, out)?;
                        out.push_str(&format!("{pad}}}\n"));
                    } else {
                        let mut merged = current_hoisted_slices();
                        let mut emitted_any = false;
                        for (local_id, needs_mut) in hoistable {
                            let Some(local) = self.routine.locals.get(local_id) else {
                                continue;
                            };
                            let Some(local_ty) = local.type_id else {
                                continue;
                            };
                            let local_name = render_borrow_or_local_name(
                                self.type_table,
                                self.package_identity,
                                self.routine,
                                local_id,
                            )?;
                            let slice_var = format!("__fol_slice_{header}_{}", local_id.0);
                            let slice_init = match self.type_table.get(local_ty) {
                                Some(LoweredType::Borrowed { .. }) => {
                                    if needs_mut {
                                        format!("(&mut *{local_name}).as_mut_slice()")
                                    } else {
                                        format!("(&*{local_name}).as_slice()")
                                    }
                                }
                                Some(LoweredType::Owned { .. }) => {
                                    if needs_mut {
                                        format!("(&mut *{local_name}).as_mut_slice()")
                                    } else {
                                        format!("(&*{local_name}).as_slice()")
                                    }
                                }
                                _ => {
                                    if needs_mut {
                                        format!("{local_name}.as_mut_slice()")
                                    } else {
                                        format!("{local_name}.as_slice()")
                                    }
                                }
                            };
                            out.push_str(&format!("{pad}let {slice_var} = {slice_init};\n"));
                            merged.insert(local_id, (slice_var, needs_mut));
                            emitted_any = true;
                        }
                        if emitted_any {
                            let _slice_guard = with_hoisted_slices(merged);
                            out.push_str(&format!("{pad}'blk_{header}: loop {{\n"));
                            self.emit_scope(body, indent + 1, out)?;
                            out.push_str(&format!("{pad}}}\n"));
                        } else {
                            out.push_str(&format!("{pad}'blk_{header}: loop {{\n"));
                            self.emit_scope(body, indent + 1, out)?;
                            out.push_str(&format!("{pad}}}\n"));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn find_hoistable_loop_slices(&self, body: &Scope) -> Vec<(LoweredLocalId, bool)> {
        if self.execution != TargetExecution::Hosted {
            return Vec::new();
        }
        let mut inner_scopes = BTreeSet::new();
        let mut inner_blocks = Vec::new();
        collect_scope_blocks_and_ids(body, &mut inner_scopes, &mut inner_blocks);

        let mut declared_inside = BTreeSet::new();
        for sid in &inner_scopes {
            if let Some(locals) = self.scope_decls.get(sid) {
                declared_inside.extend(locals.iter().copied());
            }
        }

        let mut borrowed_anywhere = BTreeSet::new();
        for instr in self.routine.instructions.iter() {
            match &instr.kind {
                LoweredInstrKind::ConstructBorrow { owner, .. } => {
                    borrowed_anywhere.insert(*owner);
                }
                LoweredInstrKind::ConstructPointer { value, .. }
                | LoweredInstrKind::ConstructOwned { value, .. } => {
                    borrowed_anywhere.insert(*value);
                }
                _ => {}
            }
        }

        let mut indexed: BTreeMap<LoweredLocalId, bool> = BTreeMap::new();
        let mut disqualified = BTreeSet::new();
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut switch_bindings = Vec::new();

        for &blk_id in &inner_blocks {
            let Some(blk) = self.routine.blocks.get(blk_id) else {
                continue;
            };
            for &instr_id in &blk.instructions {
                if let Some(&collapsed_dest) = self.store_collapses.get(&instr_id) {
                    disqualified.insert(collapsed_dest);
                }
                if self.skip_instrs.contains(&instr_id) {
                    if let Some(instr) = self.routine.instructions.get(instr_id) {
                        if let LoweredInstrKind::StoreLocal { local, .. } = instr.kind {
                            disqualified.insert(local);
                        }
                    }
                    continue;
                }
                let Some(instr) = self.routine.instructions.get(instr_id) else {
                    continue;
                };
                if let Some(res) = instr.result {
                    disqualified.insert(res);
                }
                let allowed_target: Option<(LoweredLocalId, bool, bool)> = match &instr.kind {
                    LoweredInstrKind::IndexAccess { container, index } if container != index => {
                        Some((*container, false, true))
                    }
                    LoweredInstrKind::LengthOf { operand } => Some((*operand, false, false)),
                    LoweredInstrKind::StoreIndex {
                        base,
                        path,
                        index,
                        value,
                    } if path.is_empty() && base != index && base != value => {
                        Some((*base, true, true))
                    }
                    LoweredInstrKind::ReadPlace { base, path }
                    | LoweredInstrKind::LengthOfPlace { base, path }
                        if matches!(path.first(), Some(LoweredPlaceProj::Index(_)))
                            && !path.iter().any(
                                |p| matches!(p, LoweredPlaceProj::Index(idx) if idx == base),
                            ) =>
                    {
                        Some((*base, false, true))
                    }
                    LoweredInstrKind::StoreField {
                        base, path, value, ..
                    } if matches!(path.first(), Some(LoweredPlaceProj::Index(_)))
                        && value != base
                        && !path
                            .iter()
                            .any(|p| matches!(p, LoweredPlaceProj::Index(idx) if idx == base)) =>
                    {
                        Some((*base, true, true))
                    }
                    _ => None,
                };

                reads.clear();
                writes.clear();
                collect_instr_operands(instr, &mut reads, &mut writes);
                let allowed_local = allowed_target.map(|(l, _, _)| l);
                for &r in &reads {
                    if Some(r) != allowed_local {
                        disqualified.insert(r);
                    }
                }
                for &w in &writes {
                    if Some(w) != allowed_local {
                        disqualified.insert(w);
                    }
                }
                if let Some((target, needs_mut, is_index)) = allowed_target {
                    if is_index {
                        let entry = indexed.entry(target).or_insert(false);
                        *entry |= needs_mut;
                    }
                }
            }
            if let Some(term) = &blk.terminator {
                reads.clear();
                switch_bindings.clear();
                collect_terminator_locals(term, &mut reads, &mut switch_bindings);
                disqualified.extend(reads.iter().copied());
                disqualified.extend(switch_bindings.iter().map(|(_, l)| *l));
            }
        }

        let mut out = Vec::new();
        for (local_id, needs_mut) in indexed {
            if disqualified.contains(&local_id)
                || declared_inside.contains(&local_id)
                || borrowed_anywhere.contains(&local_id)
                || hoisted_slice_for(local_id).is_some()
                || self.routine.mutex_params.contains(&local_id)
                || is_optional_borrow_slot(self.type_table, self.routine, local_id)
            {
                continue;
            }
            let Some(ty_id) = self.routine.locals.get(local_id).and_then(|l| l.type_id) else {
                continue;
            };
            let param_is_mutable = !self.routine.params.contains(&local_id)
                || crate::signatures::param_needs_mut_binding(
                    self.routine,
                    self.type_table,
                    local_id,
                    ty_id,
                );
            let can_hoist_mut = match self.type_table.get(ty_id) {
                Some(LoweredType::Vector { .. } | LoweredType::Array { .. }) => {
                    Some(param_is_mutable)
                }
                Some(LoweredType::Sequence { .. }) => Some(false),
                Some(LoweredType::Borrowed { inner, mutable }) => match self.type_table.get(*inner)
                {
                    Some(LoweredType::Vector { .. } | LoweredType::Array { .. }) => Some(*mutable),
                    Some(LoweredType::Sequence { .. }) => Some(false),
                    _ => None,
                },
                Some(LoweredType::Owned { inner }) => match self.type_table.get(*inner) {
                    Some(LoweredType::Vector { .. } | LoweredType::Array { .. }) => {
                        Some(param_is_mutable)
                    }
                    _ => None,
                },
                _ => None,
            };
            let Some(can_mut) = can_hoist_mut else {
                continue;
            };
            if needs_mut && !can_mut {
                continue;
            }
            out.push((local_id, needs_mut));
        }
        out
    }

    fn emit_switch(
        &self,
        scrutinee: LoweredLocalId,
        cases: &[(LoweredSwitchCase, LoweredBlockId, Scope)],
        default: Option<&Scope>,
        indent: usize,
        out: &mut String,
    ) -> BackendResult<()> {
        let pad = "    ".repeat(indent);
        let arm_pad = "    ".repeat(indent + 1);
        let body_pad = "    ".repeat(indent + 2);
        let scrutinee_name = render_borrow_or_local_name(
            self.type_table,
            self.package_identity,
            self.routine,
            scrutinee,
        )?;
        let scrutinee_type = self
            .routine
            .locals
            .get(scrutinee)
            .and_then(|local| local.type_id)
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("switch scrutinee {:?} has no lowered type", scrutinee),
                )
            })?;
        let is_entry = cases
            .first()
            .is_some_and(|(case, _, _)| matches!(case, LoweredSwitchCase::EntryVariant { .. }));

        if !is_entry {
            let scrut_expr = match self.type_table.get(scrutinee_type) {
                Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
                    format!("(*{scrutinee_name})")
                }
                _ => scrutinee_name,
            };
            out.push_str(&format!("{pad}match {scrut_expr} {{\n"));
            for (case, _, arm_scope) in cases {
                let LoweredSwitchCase::Int(val) = case else {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "mixed integer and entry cases in one switch terminator",
                    ));
                };
                out.push_str(&format!("{arm_pad}{val} => {{\n"));
                self.emit_scope(arm_scope, indent + 2, out)?;
                out.push_str(&format!("{arm_pad}}}\n"));
            }
            match default {
                Some(def_scope) => {
                    out.push_str(&format!("{arm_pad}_ => {{\n"));
                    self.emit_scope(def_scope, indent + 2, out)?;
                    out.push_str(&format!("{arm_pad}}}\n"));
                }
                None => {
                    out.push_str(&format!("{arm_pad}_ => {{ unreachable!(); }}\n"));
                }
            }
            out.push_str(&format!("{pad}}}\n"));
            return Ok(());
        }

        let (entry_type_path, variant_layouts) =
            resolve_entry_switch_info(Some(self.workspace), self.type_table, scrutinee_type)?;
        let move_scrutinee = self.single_block_locals.contains(&scrutinee)
            && !self.routine.params.contains(&scrutinee)
            && !self.routine.mutex_params.contains(&scrutinee)
            && !matches!(
                self.type_table.get(scrutinee_type),
                Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. })
            );
        let scrut_expr = if move_scrutinee {
            scrutinee_name.clone()
        } else {
            match self.type_table.get(scrutinee_type) {
                Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
                    format!("&*{scrutinee_name}")
                }
                _ => format!("&{scrutinee_name}"),
            }
        };
        out.push_str(&format!("{pad}match {scrut_expr} {{\n"));
        for (case, _, arm_scope) in cases {
            let LoweredSwitchCase::EntryVariant {
                variant,
                payload_binding,
            } = case
            else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "mixed entry and integer cases in one switch terminator",
                ));
            };
            let rust_variant = crate::escape_rust_field_ident(variant);
            let variant_payload = variant_layouts.and_then(|layouts| {
                layouts
                    .iter()
                    .find(|layout| layout.name == *variant)
                    .and_then(|layout| layout.payload_type)
            });
            match (variant_payload, payload_binding) {
                (Some(payload_ty), Some(binding_local)) => {
                    let binding_name = mangle_local_name(
                        self.package_identity,
                        self.routine.id,
                        *binding_local,
                        self.routine
                            .locals
                            .get(*binding_local)
                            .and_then(|l| l.name.as_deref()),
                    );
                    let transfer = if move_scrutinee {
                        "__fol_payload"
                    } else if is_copy_payload_type(
                        Some(self.workspace),
                        self.type_table,
                        payload_ty,
                    ) {
                        "*__fol_payload"
                    } else {
                        "__fol_payload.clone()"
                    };
                    let assign = if self.arm_local_bindings.contains(binding_local) {
                        let ty = render_local_type_for_inline(
                            self.workspace,
                            self.routine,
                            *binding_local,
                            self.type_table,
                            self.execution,
                        )?;
                        format!("let mut {binding_name}: {ty} = {transfer};")
                    } else {
                        format!("{binding_name} = {transfer};")
                    };
                    out.push_str(&format!(
                        "{arm_pad}{entry_type_path}::{rust_variant}(__fol_payload) => {{\n\
                         {body_pad}{assign}\n"
                    ));
                    self.emit_scope(arm_scope, indent + 2, out)?;
                    out.push_str(&format!("{arm_pad}}}\n"));
                }
                (Some(_), None) => {
                    out.push_str(&format!(
                        "{arm_pad}{entry_type_path}::{rust_variant}(_) => {{\n"
                    ));
                    self.emit_scope(arm_scope, indent + 2, out)?;
                    out.push_str(&format!("{arm_pad}}}\n"));
                }
                (None, Some(binding_local)) => {
                    let binding_name = mangle_local_name(
                        self.package_identity,
                        self.routine.id,
                        *binding_local,
                        self.routine
                            .locals
                            .get(*binding_local)
                            .and_then(|l| l.name.as_deref()),
                    );
                    let transfer = if move_scrutinee {
                        "__fol_payload"
                    } else {
                        "__fol_payload.clone()"
                    };
                    let assign = if self.arm_local_bindings.contains(binding_local) {
                        let ty = render_local_type_for_inline(
                            self.workspace,
                            self.routine,
                            *binding_local,
                            self.type_table,
                            self.execution,
                        )?;
                        format!("let mut {binding_name}: {ty} = {transfer};")
                    } else {
                        format!("{binding_name} = {transfer};")
                    };
                    out.push_str(&format!(
                        "{arm_pad}{entry_type_path}::{rust_variant}(__fol_payload) => {{\n\
                         {body_pad}{assign}\n"
                    ));
                    self.emit_scope(arm_scope, indent + 2, out)?;
                    out.push_str(&format!("{arm_pad}}}\n"));
                }
                (None, None) => {
                    out.push_str(&format!(
                        "{arm_pad}{entry_type_path}::{rust_variant} => {{\n"
                    ));
                    self.emit_scope(arm_scope, indent + 2, out)?;
                    out.push_str(&format!("{arm_pad}}}\n"));
                }
            }
        }
        let covers_all = variant_layouts.is_some_and(|layouts| cases.len() >= layouts.len());
        match default {
            Some(def_scope) if !covers_all => {
                out.push_str(&format!("{arm_pad}_ => {{\n"));
                self.emit_scope(def_scope, indent + 2, out)?;
                out.push_str(&format!("{arm_pad}}}\n"));
            }
            Some(def_scope) => {
                out.push_str(&format!(
                    "{arm_pad}#[allow(unreachable_patterns)] _ => {{\n"
                ));
                self.emit_scope(def_scope, indent + 2, out)?;
                out.push_str(&format!("{arm_pad}}}\n"));
            }
            None if !covers_all => {
                out.push_str(&format!("{arm_pad}_ => {{ unreachable!(); }}\n"));
            }
            None => {}
        }
        out.push_str(&format!("{pad}}}\n"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::analyze_cfg;
    use fol_lower::{
        LoweredBlock, LoweredBlockId, LoweredLocal, LoweredLocalId, LoweredRoutine,
        LoweredRoutineId, LoweredTerminator,
    };

    fn make_routine(terminators: Vec<LoweredTerminator>) -> LoweredRoutine {
        let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "test_fn", LoweredBlockId(0));
        let cond = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: None,
            name: Some("c".to_string()),
        });
        assert_eq!(cond, LoweredLocalId(0));
        for (idx, term) in terminators.into_iter().enumerate() {
            let id = LoweredBlockId(idx);
            let block = LoweredBlock {
                id,
                instructions: Vec::new(),
                terminator: Some(term),
            };
            routine.blocks.push(block);
        }
        routine
    }

    #[test]
    fn loop_with_break_prep_and_terminating_exit_structures_without_fallback() {
        let c = LoweredLocalId(0);
        // b0: header -> b1 (body) / b3 (exit: return)
        // b1: if c -> b2 (break prep -> b3) / b0 (continue)
        // b2: jump b3
        // b3: return
        let routine = make_routine(vec![
            LoweredTerminator::Branch {
                condition: c,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(3),
            },
            LoweredTerminator::Branch {
                condition: c,
                then_block: LoweredBlockId(2),
                else_block: LoweredBlockId(0),
            },
            LoweredTerminator::Jump {
                target: LoweredBlockId(3),
            },
            LoweredTerminator::Return { value: None },
        ]);
        let cfg = analyze_cfg(&routine).expect("cfg");
        assert!(cfg.reducible_loops.contains(&0));
        assert_eq!(cfg.loop_exits.get(&0).copied().flatten(), Some(3));
        assert!(cfg.loop_bodies[&0].contains(&2));
        assert!(!cfg.loop_bodies[&0].contains(&3));
        let mut builder = super::Builder {
            routine: &routine,
            cfg: &cfg,
            next_scope_id: 0,
            emitted: vec![false; cfg.block_count],
        };
        let mut stack = Vec::new();
        assert!(builder.build_region(0, None, &mut stack).is_some());
    }

    #[test]
    fn loop_with_early_return_and_side_effect_break_structures_without_fallback() {
        let c = LoweredLocalId(0);
        // b0: header -> b1 / b5 (exit: return)
        // b1: if c -> b2 (early return) / b3
        // b2: return
        // b3: if c -> b4 (break prep -> b5) / b0
        // b4: jump b5
        // b5: return
        let routine = make_routine(vec![
            LoweredTerminator::Branch {
                condition: c,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(5),
            },
            LoweredTerminator::Branch {
                condition: c,
                then_block: LoweredBlockId(2),
                else_block: LoweredBlockId(3),
            },
            LoweredTerminator::Return { value: None },
            LoweredTerminator::Branch {
                condition: c,
                then_block: LoweredBlockId(4),
                else_block: LoweredBlockId(0),
            },
            LoweredTerminator::Jump {
                target: LoweredBlockId(5),
            },
            LoweredTerminator::Return { value: None },
        ]);
        let cfg = analyze_cfg(&routine).expect("cfg");
        assert!(cfg.reducible_loops.contains(&0));
        assert_eq!(cfg.loop_exits.get(&0).copied().flatten(), Some(5));
        let mut builder = super::Builder {
            routine: &routine,
            cfg: &cfg,
            next_scope_id: 0,
            emitted: vec![false; cfg.block_count],
        };
        let mut stack = Vec::new();
        assert!(builder.build_region(0, None, &mut stack).is_some());
    }

    #[test]
    fn loop_slice_hoisting_disqualifies_collapsed_store_target() {
        let workspace = crate::testing::sample_lowered_workspace();
        let pkg = workspace.entry_package().identity.clone();
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Int(
            fol_types::IntWidth::DEFAULT,
        ));
        let bool_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Bool);
        let vec_id = table.intern(fol_lower::LoweredType::Vector {
            element_type: int_id,
        });
        let sig_id = table.intern(fol_lower::LoweredType::Routine(
            fol_lower::LoweredRoutineType {
                params: vec![vec_id, bool_id],
                return_type: Some(int_id),
                error_type: None,
            },
        ));
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(20), "reassign_vec", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let v = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(vec_id),
            name: Some("v".to_string()),
        });
        let cond = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(bool_id),
            name: Some("c".to_string()),
        });
        let idx = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(int_id),
            name: Some("idx".to_string()),
        });
        let elem = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(int_id),
            name: Some("elem".to_string()),
        });
        let fresh = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(4),
            type_id: Some(vec_id),
            name: Some("fresh".to_string()),
        });
        routine.params.push(v);
        routine.params.push(cond);

        let i_zero = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(0),
            result: Some(idx),
            kind: fol_lower::LoweredInstrKind::Const(fol_lower::LoweredOperand::Int(0)),
        });
        let i_idx = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(1),
            result: Some(elem),
            kind: fol_lower::LoweredInstrKind::IndexAccess {
                container: v,
                index: idx,
            },
        });
        let i_mk = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(2),
            result: Some(fresh),
            kind: fol_lower::LoweredInstrKind::ConstructLinear {
                kind: fol_lower::LoweredLinearKind::Vector,
                type_id: vec_id,
                elements: vec![elem],
            },
        });
        let i_store = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(3),
            result: None,
            kind: fol_lower::LoweredInstrKind::StoreLocal {
                local: v,
                value: fresh,
            },
        });

        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i_zero],
            terminator: Some(LoweredTerminator::Jump {
                target: LoweredBlockId(1),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![],
            terminator: Some(LoweredTerminator::Branch {
                condition: cond,
                then_block: LoweredBlockId(2),
                else_block: LoweredBlockId(3),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: vec![i_idx, i_mk, i_store],
            terminator: Some(LoweredTerminator::Jump {
                target: LoweredBlockId(1),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(3),
            instructions: vec![],
            terminator: Some(LoweredTerminator::Return { value: Some(idx) }),
        });

        let rendered = super::try_render_structured_routine(
            &workspace,
            &pkg,
            &routine,
            &table,
            fol_types::TargetExecution::Hosted,
            &[],
        )
        .expect("structured render")
        .expect("reducible routine");
        assert!(
            !rendered.contains("__fol_slice_"),
            "collapsed StoreLocal to v must prevent hoisting slice of v:\n{rendered}"
        );
    }

    #[test]
    fn loop_mutating_by_value_vec_param_emits_mut_param_and_hoists_cleanly() {
        let workspace = crate::testing::sample_lowered_workspace();
        let pkg = workspace.entry_package().identity.clone();
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Int(
            fol_types::IntWidth::DEFAULT,
        ));
        let bool_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Bool);
        let vec_id = table.intern(fol_lower::LoweredType::Vector {
            element_type: int_id,
        });
        let sig_id = table.intern(fol_lower::LoweredType::Routine(
            fol_lower::LoweredRoutineType {
                params: vec![vec_id, bool_id],
                return_type: Some(int_id),
                error_type: None,
            },
        ));
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(21), "mut_vec_param", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let v = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(vec_id),
            name: Some("v".to_string()),
        });
        let cond = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(bool_id),
            name: Some("c".to_string()),
        });
        let idx = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(int_id),
            name: Some("idx".to_string()),
        });
        routine.params.push(v);
        routine.params.push(cond);

        let i_zero = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(0),
            result: Some(idx),
            kind: fol_lower::LoweredInstrKind::Const(fol_lower::LoweredOperand::Int(0)),
        });
        let i_set = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(1),
            result: None,
            kind: fol_lower::LoweredInstrKind::StoreIndex {
                base: v,
                path: vec![],
                index: idx,
                value: idx,
            },
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i_zero],
            terminator: Some(LoweredTerminator::Jump {
                target: LoweredBlockId(1),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![],
            terminator: Some(LoweredTerminator::Branch {
                condition: cond,
                then_block: LoweredBlockId(2),
                else_block: LoweredBlockId(3),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: vec![i_set],
            terminator: Some(LoweredTerminator::Jump {
                target: LoweredBlockId(1),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(3),
            instructions: vec![],
            terminator: Some(LoweredTerminator::Return { value: Some(idx) }),
        });

        let sig = crate::signatures::render_routine_signature(&workspace, &pkg, &routine, &table)
            .expect("signature");
        assert!(
            sig.contains("mut l__pkg__entry__app__r21__l0__v"),
            "mutated by-value vec param must be declared mut:\n{sig}"
        );
        let body = super::try_render_structured_routine(
            &workspace,
            &pkg,
            &routine,
            &table,
            fol_types::TargetExecution::Hosted,
            &[],
        )
        .expect("structured render")
        .expect("reducible");
        assert!(
            body.contains(".as_mut_slice()"),
            "expected hoisted mut slice:\n{body}"
        );
    }

    #[test]
    fn store_collapse_eliminates_temp_store_local_pair() {
        let workspace = crate::testing::sample_lowered_workspace();
        let pkg = workspace.entry_package().identity.clone();
        let mut table = workspace.type_table().clone();
        let int_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Int(
            fol_types::IntWidth::DEFAULT,
        ));
        let sig_id = table.intern(fol_lower::LoweredType::Routine(
            fol_lower::LoweredRoutineType {
                params: vec![],
                return_type: Some(int_id),
                error_type: None,
            },
        ));
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(22), "collapse_test", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let tmp = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_id),
            name: Some("tmp".to_string()),
        });
        let dst = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(int_id),
            name: Some("dst".to_string()),
        });
        let i0 = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(0),
            result: Some(tmp),
            kind: fol_lower::LoweredInstrKind::Const(fol_lower::LoweredOperand::Int(42)),
        });
        let i1 = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(1),
            result: None,
            kind: fol_lower::LoweredInstrKind::StoreLocal {
                local: dst,
                value: tmp,
            },
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i0, i1],
            terminator: Some(LoweredTerminator::Return { value: Some(dst) }),
        });

        let rendered = super::try_render_structured_routine(
            &workspace,
            &pkg,
            &routine,
            &table,
            fol_types::TargetExecution::Hosted,
            &[],
        )
        .expect("structured render")
        .expect("reducible");
        assert!(rendered.contains("l__pkg__entry__app__r22__l1__dst = 42"));
        assert!(!rendered.contains("l__pkg__entry__app__r22__l0__tmp"));
    }

    #[test]
    fn option_branch_and_last_use_move_render_cleanly() {
        let workspace = crate::testing::sample_lowered_workspace();
        let pkg = workspace.entry_package().identity.clone();
        let mut table = workspace.type_table().clone();
        let str_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Str);
        let bool_id = table.intern_builtin(fol_lower::LoweredBuiltinType::Bool);
        let opt_str = table.intern(fol_lower::LoweredType::Optional { inner: str_id });
        let sig_id = table.intern(fol_lower::LoweredType::Routine(
            fol_lower::LoweredRoutineType {
                params: vec![opt_str],
                return_type: Some(str_id),
                error_type: None,
            },
        ));
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(23), "opt_if_let", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        let opt = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(opt_str),
            name: Some("opt".to_string()),
        });
        let is_nil = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(bool_id),
            name: Some("is_nil".to_string()),
        });
        let unwrapped = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(str_id),
            name: Some("val".to_string()),
        });
        let fallback = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(3),
            type_id: Some(str_id),
            name: Some("fb".to_string()),
        });
        routine.params.push(opt);

        let check_nil_id = fol_intrinsics::intrinsic_by_canonical_name("check")
            .or_else(|| fol_intrinsics::intrinsic_by_canonical_name("eq"))
            .map(|i| i.id);
        let i_check = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(0),
            result: Some(is_nil),
            kind: fol_lower::LoweredInstrKind::CheckRecoverable { operand: opt },
        });
        let _ = check_nil_id;
        let i_unwrap = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(1),
            result: Some(unwrapped),
            kind: fol_lower::LoweredInstrKind::UnwrapShell { operand: opt },
        });
        let i_fb = routine.instructions.push(fol_lower::LoweredInstr {
            id: fol_lower::LoweredInstrId(2),
            result: Some(fallback),
            kind: fol_lower::LoweredInstrKind::Const(fol_lower::LoweredOperand::Str(
                "none".to_string(),
            )),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![i_check],
            terminator: Some(LoweredTerminator::Branch {
                condition: is_nil,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(1),
            instructions: vec![i_fb],
            terminator: Some(LoweredTerminator::Return {
                value: Some(fallback),
            }),
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(2),
            instructions: vec![i_unwrap],
            terminator: Some(LoweredTerminator::Return {
                value: Some(unwrapped),
            }),
        });

        let rendered = super::try_render_structured_routine(
            &workspace,
            &pkg,
            &routine,
            &table,
            fol_types::TargetExecution::Hosted,
            &[],
        )
        .expect("structured render")
        .expect("reducible");
        assert!(rendered.contains("if "));
        assert!(
            !rendered.contains("l__pkg__entry__app__r23__l3__fb.clone()"),
            "last-use return of fallback should move without cloning:\n{rendered}"
        );
    }
}
