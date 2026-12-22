//! `diagonal-dispatch`: a function bundling `InEnum -> OutEnum` whose callers
//! statically pass one `InEnum::Vi` and immediately unpack `OutEnum::Vi`.

use std::collections::BTreeMap;

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, item_location,
    item_path, short_name,
};
use crate::analysis::{ItemId, NodeId, Program};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CallSite {
    loc: Location,
    caller: Option<ItemId>,
    module: NodeId,
    in_variant: ItemId,
    out_variant: ItemId,
}

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut calls_by_callee: BTreeMap<ItemId, Vec<CallSite>> = BTreeMap::new();
    for call in &program.facts.static_dispatch_calls {
        let loc = Location {
            file: program.files[call.file.index()].path.clone(),
            line: call.line,
        };
        calls_by_callee
            .entry(call.callee)
            .or_default()
            .push(CallSite {
                loc,
                caller: call.caller,
                module: call.module,
                in_variant: call.in_variant,
                out_variant: call.out_variant,
            });
    }

    let mut diagnostics = Vec::new();
    for disp in &program.facts.dispatchers {
        let Some(mut sites) = calls_by_callee.remove(&disp.func) else {
            continue;
        };
        sites.sort();
        sites.dedup();
        if sites.len() < 2 {
            continue;
        }
        let fn_owner = program.items[disp.func.index()].owner;
        let concerned = in_scope(&program.tree, scope, fn_owner)
            || sites
                .iter()
                .any(|site| in_scope(&program.tree, scope, site.module));
        if !concerned {
            continue;
        }

        let func_name = item_path(program, disp.func);
        let in_name = short_name(&program.items[disp.in_enum.index()].name);
        let out_name = short_name(&program.items[disp.out_enum.index()].name);
        let mut by_module: BTreeMap<NodeId, usize> = BTreeMap::new();
        let mut notes = vec![format!(
            "routes `{in_name}` -> `{out_name}` across {} distinct output variants",
            disp.distinct_out_variants
        )];
        for site in &sites {
            *by_module.entry(site.module).or_default() += 1;
            if notes.len() < HELD_IN_MIND {
                let caller_name = site.caller.map_or_else(
                    || program.tree.display(site.module),
                    |id| program.items[id.index()].name.clone(),
                );
                notes.push(format!(
                    "{}: `{caller_name}` passes `{}` and unpacks `{}`",
                    clickable(&site.loc),
                    short_name(&program.items[site.in_variant.index()].name),
                    short_name(&program.items[site.out_variant.index()].name),
                ));
            }
        }
        if sites.len() + 1 > HELD_IN_MIND {
            notes.push(format!(
                "and {}",
                counted(sites.len() - (HELD_IN_MIND - 1), "more static call site")
            ));
        }
        let mut mod_rows: Vec<(usize, String)> = by_module
            .into_iter()
            .map(|(m, c)| (c, program.tree.display(m)))
            .collect();
        mod_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        mod_rows.truncate(HELD_IN_MIND);

        diagnostics.push(Diagnostic {
            lint: Lint::DiagonalDispatch,
            key: func_name.clone(),
            message: format!(
                "`{func_name}` diagonally dispatches `{in_name}` -> `{out_name}` for {}",
                counted(sites.len(), "static round-trip call site")
            ),
            location: item_location(program, disp.func),
            notes,
            picture: Picture::Spread {
                owner: func_name,
                field: format!("{in_name} -> {out_name}"),
                modules: mod_rows,
                others: Vec::new(),
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::{DispatcherFact, StaticDispatchCallFact};
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    #[test]
    fn two_static_round_trip_sites_fire_and_one_stays_quiet() {
        let mut sample = Sample::new();
        let router = sample.module("router");
        let caller_mod = sample.module("callers");
        let req = sample.item(router, "Req", ItemKind::Type);
        let resp = sample.item(router, "Resp", ItemKind::Type);
        let req_a = sample.item(router, "Req::A", ItemKind::Variant);
        let req_b = sample.item(router, "Req::B", ItemKind::Variant);
        let resp_a = sample.item(router, "Resp::A", ItemKind::Variant);
        let resp_b = sample.item(router, "Resp::B", ItemKind::Variant);
        let dispatch = sample.item(router, "dispatch", ItemKind::Function);
        let c1 = sample.item(caller_mod, "call_a", ItemKind::Function);
        let c2 = sample.item(caller_mod, "call_b", ItemKind::Function);

        sample.program.facts.dispatchers.push(DispatcherFact {
            func: dispatch,
            in_enum: req,
            out_enum: resp,
            distinct_out_variants: 4,
        });
        sample
            .program
            .facts
            .static_dispatch_calls
            .push(StaticDispatchCallFact {
                callee: dispatch,
                caller: Some(c1),
                module: caller_mod,
                in_variant: req_a,
                out_variant: resp_a,
                file: FileId::new(0),
                line: 10,
            });
        assert!(check(&sample.program, None).is_empty());

        sample
            .program
            .facts
            .static_dispatch_calls
            .push(StaticDispatchCallFact {
                callee: dispatch,
                caller: Some(c2),
                module: caller_mod,
                in_variant: req_b,
                out_variant: resp_b,
                file: FileId::new(0),
                line: 20,
            });
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::router::dispatch");
        assert!(matches!(
            &diags[0].picture,
            Picture::Spread { field, modules, .. }
                if field == "Req -> Resp" && modules == &vec![(2, "p::callers".to_owned())]
        ));
    }
}
