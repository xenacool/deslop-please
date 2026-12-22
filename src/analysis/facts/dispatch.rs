//! Enum-to-enum dispatchers and static round-trip call sites, for `diagonal-dispatch`.

use std::collections::{BTreeSet, HashMap};

use super::{is_test_def, peel_ref_type, strip_ref};
use crate::analysis::code::{Code, Place};
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, NodeId, Program};
use crate::ir::{self, DefKind, Form, Kind, Node, Type};

/// A function taking `in_enum` and returning `out_enum` (possibly wrapped in
/// `Result`/`Option`) that switches on `in_enum` across 4+ arms each producing
/// a distinct `out_enum` variant.
#[derive(Debug, Clone)]
pub struct DispatcherFact {
    pub func: ItemId,
    pub in_enum: ItemId,
    pub out_enum: ItemId,
    pub distinct_out_variants: usize,
}

/// A call site passing a single static `in_enum` variant into a dispatcher and
/// immediately matching or binding a single `out_enum` variant from its result.
#[derive(Debug, Clone)]
pub struct StaticDispatchCallFact {
    pub callee: ItemId,
    pub caller: Option<ItemId>,
    pub module: NodeId,
    pub in_variant: ItemId,
    pub out_variant: ItemId,
    pub file: FileId,
    pub line: u32,
}

pub(super) fn extract(
    workspace: &ir::Workspace,
    program: &Program,
    code: &Code<'_>,
) -> (Vec<DispatcherFact>, Vec<StaticDispatchCallFact>) {
    let mut enum_variants: HashMap<ItemId, BTreeSet<ItemId>> = HashMap::new();
    let mut variant_to_enum: HashMap<ItemId, ItemId> = HashMap::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Variant || is_test_def(program, def, item_id) {
            continue;
        }
        if let Some(enum_id) = program.items[at].parent
            && program.items[enum_id.index()].kind == ItemKind::Type
        {
            enum_variants.entry(enum_id).or_default().insert(item_id);
            variant_to_enum.insert(item_id, enum_id);
        }
    }
    if enum_variants.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut dispatchers = Vec::new();
    let mut dispatch_map: HashMap<ItemId, (ItemId, ItemId)> = HashMap::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Function || is_test_def(program, def, item_id) {
            continue;
        }
        let Some(body) = &def.body else { continue };
        if let Some(disp) =
            detect_dispatcher(def, item_id, body, code, &enum_variants, &variant_to_enum)
        {
            dispatch_map.insert(item_id, (disp.in_enum, disp.out_enum));
            dispatchers.push(disp);
        }
    }
    if dispatchers.is_empty() {
        return (dispatchers, Vec::new());
    }

    let mut calls = Vec::new();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        for root in &place.nodes {
            scan_dispatch_calls(
                place,
                file,
                root,
                code,
                &variant_to_enum,
                &dispatch_map,
                &mut calls,
            );
        }
    }
    (dispatchers, calls)
}

fn detect_dispatcher(
    def: &ir::Def,
    item_id: ItemId,
    body: &Node,
    code: &Code<'_>,
    enum_variants: &HashMap<ItemId, BTreeSet<ItemId>>,
    variant_to_enum: &HashMap<ItemId, ItemId>,
) -> Option<DispatcherFact> {
    let ret_ty = unwrap_return_type(def.ty.as_ref()?)?;
    let out_enum = code.index.item(ret_ty.symbol.as_deref())?;
    if enum_variants.get(&out_enum)?.len() < 4 {
        return None;
    }

    let mut in_candidates = Vec::new();
    for param in &def.params {
        if param.receiver {
            continue;
        }
        let Some(ty) = param.ty.as_ref().map(peel_ref_type) else {
            continue;
        };
        let Some(in_enum) = code.index.item(ty.symbol.as_deref()) else {
            continue;
        };
        if in_enum != out_enum && enum_variants.get(&in_enum).is_some_and(|v| v.len() >= 4) {
            in_candidates.push((param.name.as_str(), in_enum));
        }
    }
    if in_candidates.is_empty() {
        return None;
    }

    let mut best: Option<(ItemId, usize)> = None;
    for (pname, in_enum) in in_candidates {
        let mut distinct_out: BTreeSet<ItemId> = BTreeSet::new();
        lang::walk(body, &mut |node, _| {
            if node.kind != Kind::Branch || node.children.len() < 5 {
                return;
            }
            let scrut = strip_ref(&node.children[0]);
            if scrut.kind != Kind::Local || scrut.name() != pname {
                return;
            }
            for arm in &node.children[1..] {
                let Some(val) = arm.children.last() else {
                    continue;
                };
                let mut arm_outs = BTreeSet::new();
                lang::walk(val, &mut |sub, _| {
                    if let Some(sym_id) = code.index.item(sub.symbol.as_deref())
                        && variant_to_enum.get(&sym_id) == Some(&out_enum)
                    {
                        arm_outs.insert(sym_id);
                    }
                });
                if arm_outs.len() == 1 {
                    distinct_out.extend(arm_outs);
                }
            }
        });
        if distinct_out.len() >= 4 && best.is_none_or(|(_, n)| distinct_out.len() > n) {
            best = Some((in_enum, distinct_out.len()));
        }
    }
    let (in_enum, distinct_out_variants) = best?;
    Some(DispatcherFact {
        func: item_id,
        in_enum,
        out_enum,
        distinct_out_variants,
    })
}

fn scan_dispatch_calls(
    place: &Place<'_>,
    file: FileId,
    root: &Node,
    code: &Code<'_>,
    variant_to_enum: &HashMap<ItemId, ItemId>,
    dispatch_map: &HashMap<ItemId, (ItemId, ItemId)>,
    out: &mut Vec<StaticDispatchCallFact>,
) {
    lang::walk(root, &mut |node, above| {
        if node.kind != Kind::Call || node.children.is_empty() {
            return;
        }
        let Some(callee) = code.index.item(node.children[0].symbol.as_deref()) else {
            return;
        };
        let Some(&(in_enum, out_enum)) = dispatch_map.get(&callee) else {
            return;
        };
        let mut in_vars = BTreeSet::new();
        for arg in &node.children[1..] {
            lang::walk(arg, &mut |sub, _| {
                if let Some(sym_id) = code.index.item(sub.symbol.as_deref())
                    && variant_to_enum.get(&sym_id) == Some(&in_enum)
                {
                    in_vars.insert(sym_id);
                }
            });
        }
        if in_vars.len() != 1 {
            return;
        }
        let mut out_vars = BTreeSet::new();
        for parent in above.iter().rev().take(4) {
            if matches!(parent.kind, Kind::Branch | Kind::Bind) {
                lang::walk(parent, &mut |sub, _| {
                    if let Some(sym_id) = code.index.item(sub.symbol.as_deref())
                        && variant_to_enum.get(&sym_id) == Some(&out_enum)
                    {
                        out_vars.insert(sym_id);
                    }
                });
                if !out_vars.is_empty() {
                    break;
                }
            }
        }
        if out_vars.len() == 1 {
            out.push(StaticDispatchCallFact {
                callee,
                caller: place.holder,
                module: place.from,
                in_variant: *in_vars.iter().next().unwrap(),
                out_variant: *out_vars.iter().next().unwrap(),
                file,
                line: node.line,
            });
        }
    });
}

fn unwrap_return_type(ty: &Type) -> Option<&Type> {
    if matches!(ty.form, Some(Form::Optional | Form::Results)) && !ty.args.is_empty() {
        return ty.args.first();
    }
    if matches!(lang::last(&ty.name), "Result" | "Option" | "Optional") && !ty.args.is_empty() {
        return ty.args.first();
    }
    Some(ty)
}
