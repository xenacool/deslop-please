//! `parse-bypass`: an exported field refined inside its type and re-validated
//! with the same bounds or finiteness check outside.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, item_path,
    listed, short_name,
};
use crate::analysis::{ItemId, NodeId, Program};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct OutsideSite {
    loc: Location,
    holder: Option<ItemId>,
    module: NodeId,
    validator: &'static str,
}

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    struct FieldChecks {
        owner: ItemId,
        inside_keys: BTreeSet<String>,
        outside: Vec<(OutsideSite, String)>,
    }

    let mut by_field: BTreeMap<ItemId, FieldChecks> = BTreeMap::new();
    for fact in &program.facts.field_validations {
        let entry = by_field.entry(fact.field).or_insert_with(|| FieldChecks {
            owner: fact.owner,
            inside_keys: BTreeSet::new(),
            outside: Vec::new(),
        });
        if fact.inside_owner {
            entry.inside_keys.insert(fact.validation_key.clone());
        } else {
            entry.outside.push((
                OutsideSite {
                    loc: Location {
                        file: program.files[fact.file.index()].path.clone(),
                        line: fact.line,
                    },
                    holder: fact.holder,
                    module: fact.module,
                    validator: fact.validator,
                },
                fact.validation_key.clone(),
            ));
        }
    }

    let mut diagnostics = Vec::new();
    for (field_id, checks) in by_field {
        if checks.inside_keys.is_empty() {
            continue;
        }
        let mut outside: Vec<OutsideSite> = checks
            .outside
            .into_iter()
            .filter(|(_, key)| checks.inside_keys.contains(key))
            .map(|(site, _)| site)
            .collect();
        if outside.is_empty() {
            continue;
        }
        outside.sort();
        outside.dedup();

        let owner_mod = program.items[checks.owner.index()].owner;
        let concerned = in_scope(&program.tree, scope, owner_mod)
            || outside
                .iter()
                .any(|site| in_scope(&program.tree, scope, site.module));
        if !concerned {
            continue;
        }

        let field_full = item_path(program, field_id);
        let owner_full = item_path(program, checks.owner);
        let field_short = short_name(&program.items[field_id.index()].name).to_owned();
        let matched_validators: BTreeSet<&'static str> =
            outside.iter().map(|site| site.validator).collect();
        let validators: Vec<String> = matched_validators.into_iter().map(str::to_owned).collect();
        let mut notes = vec![format!(
            "public field refined inside `{owner_full}` with {} and re-checked outside",
            listed(&validators)
        )];
        let mut by_module: BTreeMap<NodeId, usize> = BTreeMap::new();
        for site in &outside {
            *by_module.entry(site.module).or_default() += 1;
            if notes.len() < HELD_IN_MIND {
                let caller_name = site.holder.map_or_else(
                    || program.tree.display(site.module),
                    |id| program.items[id.index()].name.clone(),
                );
                notes.push(format!(
                    "{}: `{caller_name}` re-checks `.{}()`",
                    clickable(&site.loc),
                    site.validator
                ));
            }
        }
        if outside.len() + 1 > HELD_IN_MIND {
            notes.push(format!(
                "and {}",
                counted(outside.len() - (HELD_IN_MIND - 1), "more re-check")
            ));
        }
        let mut mod_rows: Vec<(usize, String)> = by_module
            .into_iter()
            .map(|(m, c)| (c, program.tree.display(m)))
            .collect();
        mod_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        mod_rows.truncate(HELD_IN_MIND);

        diagnostics.push(Diagnostic {
            lint: Lint::ParseBypass,
            key: field_full.clone(),
            message: format!(
                "`{field_full}` is public and re-validated outside its type in {}",
                counted(outside.len(), "place")
            ),
            location: outside.first().map(|site| site.loc.clone()),
            notes,
            picture: Picture::Spread {
                owner: owner_full,
                field: field_short,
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
    use crate::analysis::facts::FieldValidationFact;
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    #[test]
    fn matching_bounds_fire_and_mismatched_quantization_bounds_stay_quiet() {
        let mut sample = Sample::new();
        let owner_mod = sample.module("rpg");
        let caller_mod = sample.module("world");
        let stats = sample.item(owner_mod, "Stats", ItemKind::Type);
        let hp = sample.item(owner_mod, "Stats::hp", ItemKind::Field);
        let caller = sample.item(caller_mod, "bucket_key", ItemKind::Function);

        sample
            .program
            .facts
            .field_validations
            .push(FieldValidationFact {
                field: hp,
                owner: stats,
                validator: "clamp",
                validation_key: "clamp:int:0,int:100".into(),
                inside_owner: true,
                holder: None,
                module: owner_mod,
                file: FileId::new(0),
                line: 8,
            });
        // A coarser 3-bit hash bucket `.clamp(0, 7)` does not match `0..=100`.
        sample
            .program
            .facts
            .field_validations
            .push(FieldValidationFact {
                field: hp,
                owner: stats,
                validator: "clamp",
                validation_key: "clamp:int:0,int:7".into(),
                inside_owner: false,
                holder: Some(caller),
                module: caller_mod,
                file: FileId::new(0),
                line: 20,
            });
        assert!(check(&sample.program, None).is_empty());

        // Re-clamping the same `0..=100` bound outside fires.
        sample
            .program
            .facts
            .field_validations
            .push(FieldValidationFact {
                field: hp,
                owner: stats,
                validator: "clamp",
                validation_key: "clamp:int:0,int:100".into(),
                inside_owner: false,
                holder: Some(caller),
                module: caller_mod,
                file: FileId::new(0),
                line: 24,
            });
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::rpg::Stats::hp");
        assert!(matches!(
            &diags[0].picture,
            Picture::Spread { field, modules, .. }
                if field == "hp" && modules == &vec![(1, "p::world".to_owned())]
        ));
    }
}
