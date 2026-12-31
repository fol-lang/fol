//! Joining what a share of the routines was found to be into its package.

use super::TypedProgram;
use crate::shares::Renumbered;

impl TypedProgram {
    /// Takes over what `part`, a copy of this program that went on to type the
    /// routines of other source units, found about them. Both have the first
    /// `shared_types` types.
    pub(crate) fn absorb(&mut self, part: TypedProgram, shared_types: usize) {
        let TypedProgram {
            capability_model: _,
            target_board: _,
            pointer_width: _,
            resolved: _,
            type_table,
            builtins: _,
            source_units: _,
            symbols,
            nodes,
            references,
            standards: _,
            conformances: _,
            apparent_type_overrides,
            external_declarations: _,
            external_templates: _,
            external_declaration_origins: _,
            method_call_targets,
            call_signatures,
            routine_exit_types,
            constraint_call_sites,
            procedure_invokes,
            record_layouts: _,
            entry_layouts: _,
            active_instantiations: _,
            moved_bindings,
            move_ways,
            moved_fields,
            payload_views,
            payload_takes,
            payload_splits,
            split_payloads,
            eventual_moves,
            recoverable_eventual_obligations,
            ownership_history,
            active_borrows,
            borrow_bindings,
            ended_loans,
            borrow_history,
            owner_borrow_history,
            returned_borrows,
            active_mutex_guards,
            deferred_binding_uses,
            task_borrowed_bindings,
            bor_env_closures,
            erased_symbols: _,
            deferred_transfer_conflict,
            capability_claims: _,
            generic_capability_constraints: _,
            has_fin_types: _,
            log_signatures: _,
            imported_relations: _,
            logic_queries,
            logic: _,
            routines_by_name: _,
            type_decl_scopes: _,
            contains_full_channel_cache: _,
            moves_on_transfer_cache: _,
            reported_errors: _,
            failures,
            failed_bindings,
            disturbed_bindings,
            loop_breaks: _,
            repeated_rounds: _,
            body_facts: _,
        } = part;

        let ids = Renumbered::join(&mut self.type_table, &type_table, shared_types);
        for (shell, apparent) in apparent_type_overrides {
            self.record_apparent_type_override(ids.of(shell), ids.of(apparent));
        }

        for (id, mut symbol) in symbols.into_own() {
            ids.in_all(&mut symbol.declared_type);
            ids.in_all(&mut symbol.receiver_type);
            ids.in_constraints(symbol.generic_constraints.values_mut());
            self.symbols.insert(id, symbol);
        }
        for (id, mut node) in nodes.into_own() {
            ids.in_all(&mut node.inferred_type);
            let effect = node.recoverable_effect.iter_mut();
            ids.in_all(effect.map(|effect| &mut effect.error_type));
            ids.in_all(&mut node.intrinsic_param_types);
            self.nodes.insert(id, node);
        }
        for (id, mut reference) in references.into_own() {
            ids.in_all(&mut reference.resolved_type);
            let effect = reference.recoverable_effect.iter_mut();
            ids.in_all(effect.map(|effect| &mut effect.error_type));
            self.references.insert(id, reference);
        }

        self.method_call_targets.extend(method_call_targets);
        for (id, mut signature) in call_signatures {
            self.call_signatures.entry(id).or_insert_with(|| {
                ids.in_routine(&mut signature);
                signature
            });
        }
        for (id, (mut result, mut error)) in routine_exit_types {
            ids.in_all(&mut result);
            ids.in_all(&mut error);
            self.routine_exit_types.insert(id, (result, error));
        }
        self.constraint_call_sites.extend(constraint_call_sites);
        self.procedure_invokes.extend(procedure_invokes);
        for (id, mut query) in logic_queries {
            ids.in_place(&mut query.result_type);
            self.logic_queries.insert(id, query);
        }

        self.moved_bindings.extend(moved_bindings);
        for (origin, way) in move_ways {
            self.note_move_way(origin, way);
        }
        self.moved_fields.extend(moved_fields);
        for (id, mut view) in payload_views {
            ids.in_place(&mut view.payload);
            self.payload_views.insert(id, view);
        }
        self.payload_takes.extend(payload_takes);
        self.payload_splits.extend(payload_splits);
        self.split_payloads.extend(split_payloads);
        self.eventual_moves.extend(eventual_moves);
        self.recoverable_eventual_obligations
            .extend(recoverable_eventual_obligations);
        for (id, events) in ownership_history {
            let known = self.ownership_history.entry(id).or_default();
            for event in events {
                if !known.contains(&event) {
                    known.push(event);
                }
            }
        }
        self.active_borrows.extend(active_borrows);
        self.borrow_bindings.extend(borrow_bindings);
        for (statement, ended) in ended_loans {
            self.ended_loans.entry(statement).or_insert(ended);
        }
        self.borrow_history.extend(borrow_history);
        self.owner_borrow_history.extend(owner_borrow_history);
        self.returned_borrows.extend(returned_borrows);
        self.active_mutex_guards.extend(active_mutex_guards);
        self.deferred_binding_uses.extend(deferred_binding_uses);
        self.task_borrowed_bindings.extend(task_borrowed_bindings);
        self.bor_env_closures.extend(bor_env_closures);
        if deferred_transfer_conflict.is_some() {
            self.deferred_transfer_conflict = deferred_transfer_conflict;
        }
        self.failures += failures;
        self.failed_bindings.extend(failed_bindings);
        self.disturbed_bindings.extend(disturbed_bindings);
    }

    /// Ends the joining of shares.
    pub(crate) fn settle(&mut self) {
        self.type_table.settle();
        self.symbols.settle();
        self.nodes.settle();
        self.references.settle();
    }
}
