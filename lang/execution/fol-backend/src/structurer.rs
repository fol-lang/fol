use crate::{
    control::{is_copy_payload_type, render_terminator_for_execution, resolve_entry_switch_info},
    instructions::{
        is_optional_borrow_slot, render_borrow_or_local_name,
        render_core_instruction_for_execution_with_moves, render_local_name, LastUseMoveKind,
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
        // Pull loop-dominated terminating blocks (early returns/reports) into the loop body.
        let Some(body) = loop_bodies.get_mut(&h) else {
            continue;
        };
        let mut ext_work: VecDeque<usize> = body.iter().copied().collect();
        while let Some(curr) = ext_work.pop_front() {
            for &s in &succs[curr] {
                if !body.contains(&s) && always_terminates[s] && dominates(h, s) {
                    body.insert(s);
                    ext_work.push_back(s);
                }
            }
        }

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
        let normal_exits: Vec<usize> = exits
            .into_iter()
            .filter(|&e| {
                !reducible_loops.iter().any(|&outer| {
                    outer != h
                        && dominates(outer, h)
                        && (outer == e || loop_exits.get(&outer).copied().flatten() == Some(e))
                })
            })
            .collect();
        if normal_exits.len() <= 1 {
            reducible_loops.insert(h);
            loop_exits.insert(h, normal_exits.into_iter().next());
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
        | LoweredInstrKind::ForeignCall { args, .. }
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
        LoweredInstrKind::Query {
            relation,
            rel_args,
            args,
            ..
        } => {
            if let LoweredQueryRelation::Value(local) = relation {
                reads.push(*local);
            }
            reads.extend(rel_args.iter().copied());
            reads.extend(args.iter().copied());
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
        LoweredInstrKind::ForeignCall { .. }
            | LoweredInstrKind::Query { .. }
            | LoweredInstrKind::ConstructBorrow { .. }
    )
}

pub(crate) fn compute_block_local_inlines(
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
) -> BTreeMap<LoweredLocalId, LoweredInstrId> {
    let mut touched: BTreeMap<LoweredLocalId, BTreeSet<usize>> = BTreeMap::new();
    let mut first_def: BTreeMap<LoweredLocalId, Option<(usize, LoweredInstrId)>> = BTreeMap::new();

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
                first_def.entry(binding).or_insert(None);
            }
        }
    }

    let mut result = BTreeMap::new();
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
        if matches!(type_table.get(type_id), Some(LoweredType::Borrowed { .. })) {
            continue;
        }
        let Some(blocks) = touched.get(&local_id) else {
            continue;
        };
        if blocks.len() != 1 {
            continue;
        }
        if let Some(Some((_, instr_id))) = first_def.get(&local_id) {
            result.insert(local_id, *instr_id);
        }
    }
    result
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
                LoweredInstrKind::ForeignCall { .. }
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

pub(crate) fn try_render_structured_routine(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    extra_top_decls: &[String],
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

    let inline_defs = compute_block_local_inlines(routine, type_table);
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

    // Place every non-inline, non-parameter local at its lowest common lexical scope.
    let mut scope_decls: BTreeMap<usize, Vec<LoweredLocalId>> = BTreeMap::new();
    for (local_id, _) in routine.locals.iter_with_ids() {
        if routine.params.contains(&local_id)
            || inline_defs.contains_key(&local_id)
            || arm_local_bindings.contains(&local_id)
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
        extra_root_decls: extra_top_decls,
        root_scope_id: root_scope.id,
    };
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
    extra_root_decls: &'a [String],
    root_scope_id: usize,
}

impl<'a> EmitCtx<'a> {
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
                let decl = crate::signatures::render_local_declaration_with_indent(
                    self.workspace,
                    self.package_identity,
                    self.routine,
                    local_id,
                    local,
                    self.type_table,
                    self.execution,
                    &pad,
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
        for stmt in &scope.stmts {
            match stmt {
                Stmt::BlockInstrs { block } => {
                    let blk = self.routine.blocks.get(*block).ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("lowered block {:?} is missing", block),
                        )
                    })?;
                    for &instr_id in &blk.instructions {
                        let instr = self.routine.instructions.get(instr_id).ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                format!("lowered instruction {:?} is missing", instr_id),
                            )
                        })?;
                        let rendered = render_core_instruction_for_execution_with_moves(
                            Some(self.workspace),
                            self.package_identity,
                            self.type_table,
                            self.routine,
                            instr,
                            self.execution,
                            self.last_use_moves.get(&instr_id),
                        )?;
                        if let Some(res_id) = instr.result {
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
                    let cond = render_local_name(self.package_identity, self.routine, *condition)?;
                    let then_empty = then_branch.stmts.is_empty()
                        && self.scope_decls.get(&then_branch.id).is_none();
                    let else_empty = else_branch.stmts.is_empty()
                        && self.scope_decls.get(&else_branch.id).is_none();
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
                    out.push_str(&format!("{pad}'blk_{header}: loop {{\n"));
                    self.emit_scope(body, indent + 1, out)?;
                    out.push_str(&format!("{pad}}}\n"));
                }
            }
        }
        Ok(())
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
        let scrut_expr = match self.type_table.get(scrutinee_type) {
            Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
                format!("&*{scrutinee_name}")
            }
            _ => format!("&{scrutinee_name}"),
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
                    let transfer = if is_copy_payload_type(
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
                    let assign = if self.arm_local_bindings.contains(binding_local) {
                        let ty = render_local_type_for_inline(
                            self.workspace,
                            self.routine,
                            *binding_local,
                            self.type_table,
                            self.execution,
                        )?;
                        format!("let mut {binding_name}: {ty} = __fol_payload.clone();")
                    } else {
                        format!("{binding_name} = __fol_payload.clone();")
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
