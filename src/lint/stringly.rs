//! `stringly-enum`: a string-typed field assigned and case-split against a
//! small finite set of string literals instead of a real enum.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, item_location,
    item_path, listed,
};
use crate::analysis::{ItemId, NodeId, Program};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    struct FieldStats {
        owner: ItemId,
        assigned: BTreeSet<String>,
        compared: BTreeSet<String>,
        sites: BTreeSet<(String, u32)>,
    }

    let mut by_field: BTreeMap<ItemId, FieldStats> = BTreeMap::new();
    for fact in &program.facts.string_fields.literals {
        let entry = by_field.entry(fact.field).or_insert_with(|| FieldStats {
            owner: fact.owner,
            assigned: BTreeSet::new(),
            compared: BTreeSet::new(),
            sites: BTreeSet::new(),
        });
        if fact.assigned {
            entry.assigned.insert(fact.literal.clone());
        } else {
            entry.compared.insert(fact.literal.clone());
            let path = program.files[fact.file.index()].path.clone();
            entry.sites.insert((path, fact.line));
        }
    }

    let mut diagnostics = Vec::new();
    for (field_id, stats) in by_field {
        if stats.assigned.len() < 2
            || stats.compared.len() < 2
            || !program.facts.string_fields.case_splits.contains(&field_id)
        {
            continue;
        }
        let has_dynamic = program.facts.string_fields.dynamic.contains(&field_id);
        let overlap = stats.assigned.intersection(&stats.compared).count();
        let is_closed_two = !has_dynamic && overlap >= 1;
        let is_multi_branch = stats.compared.len() >= 3;
        if !is_closed_two && !is_multi_branch {
            continue;
        }
        let owner_mod = program.items[stats.owner.index()].owner;
        if !in_scope(&program.tree, scope, owner_mod) {
            continue;
        }
        let full = item_path(program, field_id);
        let assigned_lits: Vec<String> = stats.assigned.iter().cloned().collect();
        let compared_lits: Vec<String> = stats.compared.iter().cloned().collect();
        let mut notes = vec![format!(
            "literals compared ({}): {}",
            compared_lits.len(),
            listed(&compared_lits)
        )];
        for (file, line) in stats.sites.iter().take(HELD_IN_MIND.saturating_sub(1)) {
            notes.push(format!(
                "{}: compared here",
                clickable(&Location {
                    file: file.clone(),
                    line: *line,
                })
            ));
        }
        diagnostics.push(Diagnostic {
            lint: Lint::StringlyEnum,
            key: full.clone(),
            message: format!(
                "`{full}` is used as a stringly-typed enum: {} assigned, {} compared",
                counted(assigned_lits.len(), "literal"),
                counted(compared_lits.len(), "literal")
            ),
            location: item_location(program, field_id),
            notes,
            picture: Picture::Groups {
                owner: full,
                rows: vec![
                    (
                        "assigned".to_owned(),
                        format!(
                            "{} ({})",
                            counted(assigned_lits.len(), "literal"),
                            listed(&assigned_lits)
                        ),
                    ),
                    (
                        "compared".to_owned(),
                        format!(
                            "{} ({})",
                            counted(compared_lits.len(), "literal"),
                            listed(&compared_lits)
                        ),
                    ),
                ],
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::StringFieldLitFact;
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    fn add_lit(
        sample: &mut Sample,
        field: ItemId,
        owner: ItemId,
        assigned: bool,
        literal: &str,
        line: u32,
    ) {
        sample
            .program
            .facts
            .string_fields
            .literals
            .push(StringFieldLitFact {
                field,
                owner,
                assigned,
                literal: literal.into(),
                file: FileId::new(0),
                line,
            });
    }

    #[test]
    fn case_split_requirement_and_closed_vs_dynamic_gates() {
        let mut sample = Sample::new();
        let m = sample.module("crisis");
        let owner = sample.item(m, "Crisis", ItemKind::Type);
        let field = sample.item(m, "Crisis::kind", ItemKind::Field);

        add_lit(&mut sample, field, owner, true, "\"famine\"", 5);
        add_lit(&mut sample, field, owner, true, "\"plague\"", 6);
        add_lit(&mut sample, field, owner, false, "\"famine\"", 10);
        add_lit(&mut sample, field, owner, false, "\"plague\"", 11);

        // Without a case-split site (e.g. only scattered lookups), stays quiet.
        assert!(check(&sample.program, None).is_empty());

        // Adding a case-split fires for a closed 2-literal field.
        sample.program.facts.string_fields.case_splits.insert(field);
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::crisis::Crisis::kind");
        assert!(matches!(
            &diags[0].picture,
            Picture::Groups { rows, .. } if rows.len() == 2 && rows[0].0 == "assigned"
        ));

        // Marking the field dynamic suppresses a 2-literal field until >= 3 compared literals.
        sample.program.facts.string_fields.dynamic.insert(field);
        assert!(check(&sample.program, None).is_empty());

        add_lit(&mut sample, field, owner, false, "\"revolt\"", 12);
        assert_eq!(check(&sample.program, None).len(), 1);
    }
}
