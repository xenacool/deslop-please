//! String-typed fields assigned and case-split on small literal sets, for `stringly-enum`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{is_test_def, peel_ref_type, strip_ref};
use crate::analysis::access::Methods;
use crate::analysis::code::Code;
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, Program};
use crate::ir::{self, DefKind, Kind, Node};

/// A string-typed field assigned or compared against a short string literal.
#[derive(Debug, Clone)]
pub struct StringFieldLitFact {
    pub field: ItemId,
    pub owner: ItemId,
    pub assigned: bool,
    pub literal: String,
    pub file: FileId,
    pub line: u32,
}

/// Aggregated literal writes, comparisons, case-splits, and dynamic writes for
/// string fields in non-test code.
#[derive(Debug, Default)]
pub struct StringFieldFacts {
    pub literals: Vec<StringFieldLitFact>,
    pub case_splits: BTreeSet<ItemId>,
    pub dynamic: BTreeSet<ItemId>,
}

pub(super) fn extract(
    workspace: &ir::Workspace,
    program: &Program,
    code: &Code<'_>,
) -> StringFieldFacts {
    let mut string_fields: HashMap<ItemId, ItemId> = HashMap::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Field || is_test_def(program, def, item_id) {
            continue;
        }
        let Some(owner) = program.items[at].parent else {
            continue;
        };
        if program.items[owner.index()].kind != ItemKind::Type {
            continue;
        }
        let language = program.tree.node(program.items[at].owner).language;
        let types = lang::types(language);
        if let Some(ty) = &def.ty
            && types.strings.contains(&lang::last(&peel_ref_type(ty).name))
        {
            string_fields.insert(item_id, owner);
        }
    }
    if string_fields.is_empty() {
        return StringFieldFacts::default();
    }

    let mut out = StringFieldFacts::default();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        let methods = lang::methods(place.language);
        let scanner = Scanner {
            file,
            code,
            methods,
            string_fields: &string_fields,
        };
        for root in &place.nodes {
            scanner.scan(root, &mut out);
        }
    }
    out
}

struct Scanner<'a> {
    file: FileId,
    code: &'a Code<'a>,
    methods: &'a Methods,
    string_fields: &'a HashMap<ItemId, ItemId>,
}

impl<'a> Scanner<'a> {
    fn scan(&self, root: &Node, out: &mut StringFieldFacts) {
        lang::walk(root, &mut |node, _| match node.kind {
            Kind::Assign if node.children.len() == 2 => {
                self.record_write(
                    node.children[0].symbol.as_deref(),
                    &node.children[1],
                    node.line,
                    out,
                );
            }
            Kind::Init if node.children.len() == 1 => {
                self.record_write(node.symbol.as_deref(), &node.children[0], node.line, out);
            }
            Kind::Branch => {
                self.check_match(node, out);
                self.check_branch_chain(node, out);
            }
            Kind::Op if matches!(node.name(), "&&" | "||" | "and" | "or") => {
                self.check_bool_expr(node, out);
            }
            Kind::Op
                if matches!(node.name(), "==" | "!=" | "===" | "!==")
                    && node.children.len() == 2 =>
            {
                self.check_eq(node, out);
            }
            _ => {}
        });
    }

    fn record_write(
        &self,
        lhs_symbol: Option<&str>,
        rhs: &Node,
        line: u32,
        out: &mut StringFieldFacts,
    ) {
        let Some(field) = self.code.index.item(lhs_symbol) else {
            return;
        };
        let Some(&owner) = self.string_fields.get(&field) else {
            return;
        };
        let mut lits = Vec::new();
        let all_static = self.collect_assigned_lits(rhs, field, &mut lits);
        for literal in lits {
            out.literals.push(StringFieldLitFact {
                field,
                owner,
                assigned: true,
                literal,
                file: self.file,
                line,
            });
        }
        if !all_static {
            out.dynamic.insert(field);
        }
    }

    fn collect_assigned_lits(&self, rhs: &Node, field: ItemId, out: &mut Vec<String>) -> bool {
        let cur = unwrap_single_block(rhs);
        if let Some(lit) = assigned_string_lit(cur) {
            out.push(lit);
            return true;
        }
        if self.is_same_field_copy(cur, field) {
            return true;
        }
        if cur.kind == Kind::Branch && cur.children.len() >= 3 {
            let rest = &cur.children[1..];
            if rest
                .iter()
                .any(|c| c.kind == Kind::Other && matches!(c.name(), "arm" | "case" | "default"))
            {
                let mut all_static = true;
                for arm in rest {
                    if let Some(val) = arm.children.last() {
                        all_static &= self.collect_assigned_lits(val, field, out);
                    } else {
                        all_static = false;
                    }
                }
                return all_static;
            }
            let mut all_static = self.collect_assigned_lits(&rest[0], field, out);
            for alt in &rest[1..] {
                if alt.kind == Kind::Other && alt.name() == "elif" {
                    if let Some(val) = alt.children.get(1) {
                        all_static &= self.collect_assigned_lits(val, field, out);
                    } else {
                        all_static = false;
                    }
                } else {
                    all_static &= self.collect_assigned_lits(alt, field, out);
                }
            }
            return all_static;
        }
        false
    }

    fn is_same_field_copy(&self, rhs: &Node, field: ItemId) -> bool {
        let mut cur = strip_ref(rhs);
        if cur.kind == Kind::Call
            && let Some(c0) = cur.children.first()
            && c0.kind == Kind::Field
            && (self.methods.copies.contains(&c0.name()) || c0.name() == "to_string")
            && let Some(recv) = c0.children.first()
        {
            cur = strip_ref(recv);
        }
        self.code.index.item(cur.symbol.as_deref()) == Some(field)
    }

    fn check_eq(&self, node: &Node, out: &mut StringFieldFacts) {
        let a = strip_ref(&node.children[0]);
        let b = strip_ref(&node.children[1]);
        for (expr, lit_node) in [(a, b), (b, a)] {
            let Some(literal) = short_string_lit(lit_node) else {
                continue;
            };
            let cur = unwrap_string_view(expr, self.methods);
            if let Some(field) = self.code.index.item(cur.symbol.as_deref())
                && let Some(&owner) = self.string_fields.get(&field)
            {
                out.literals.push(StringFieldLitFact {
                    field,
                    owner,
                    assigned: false,
                    literal,
                    file: self.file,
                    line: node.line,
                });
            }
        }
    }

    fn check_match(&self, node: &Node, out: &mut StringFieldFacts) {
        if node.children.len() < 4 {
            return;
        }
        let scrut = unwrap_string_view(strip_ref(&node.children[0]), self.methods);
        let Some(field) = self.code.index.item(scrut.symbol.as_deref()) else {
            return;
        };
        let Some(&owner) = self.string_fields.get(&field) else {
            return;
        };
        let mut arm_lits = BTreeSet::new();
        for arm in &node.children[1..] {
            if arm.kind != Kind::Other
                || !matches!(arm.name(), "arm" | "case")
                || arm.children.len() < 2
            {
                continue;
            }
            for pat in &arm.children[..arm.children.len() - 1] {
                lang::walk(pat, &mut |sub, _| {
                    if let Some(lit) = short_string_lit(sub) {
                        arm_lits.insert(lit);
                    }
                });
            }
        }
        if arm_lits.len() < 2 {
            return;
        }
        out.case_splits.insert(field);
        for literal in arm_lits {
            out.literals.push(StringFieldLitFact {
                field,
                owner,
                assigned: false,
                literal,
                file: self.file,
                line: node.line,
            });
        }
    }

    fn check_branch_chain(&self, node: &Node, out: &mut StringFieldFacts) {
        if node.children.len() < 3 {
            return;
        }
        if node.children[1..]
            .iter()
            .any(|c| c.kind == Kind::Other && matches!(c.name(), "arm" | "case" | "default"))
        {
            return;
        }
        let mut by_field: BTreeMap<ItemId, BTreeSet<String>> = BTreeMap::new();
        self.collect_branch_chain_lits(node, &mut by_field);
        for (field, lits) in by_field {
            if lits.len() >= 2 {
                out.case_splits.insert(field);
            }
        }
    }

    fn collect_branch_chain_lits(
        &self,
        branch: &Node,
        by_field: &mut BTreeMap<ItemId, BTreeSet<String>>,
    ) {
        let Some(cond) = branch.children.first() else {
            return;
        };
        self.collect_expr_lits(cond, by_field);
        for alt in branch.children.iter().skip(2) {
            if alt.kind == Kind::Other && alt.name() == "elif" {
                if let Some(elif_cond) = alt.children.first() {
                    self.collect_expr_lits(elif_cond, by_field);
                }
            } else {
                let unwrapped = unwrap_single_block(alt);
                if unwrapped.kind == Kind::Branch {
                    self.collect_branch_chain_lits(unwrapped, by_field);
                }
            }
        }
    }

    fn check_bool_expr(&self, node: &Node, out: &mut StringFieldFacts) {
        let mut by_field: BTreeMap<ItemId, BTreeSet<String>> = BTreeMap::new();
        self.collect_expr_lits(node, &mut by_field);
        for (field, lits) in by_field {
            if lits.len() >= 2 {
                out.case_splits.insert(field);
            }
        }
    }

    /// Collect string-field equality comparisons against short string literals
    /// within one direct predicate expression, stopping at nested closures,
    /// blocks, branches, or loops so independent `.find(|x| ...)` lookups do
    /// not merge into an enclosing boolean expression.
    fn collect_expr_lits(&self, node: &Node, by_field: &mut BTreeMap<ItemId, BTreeSet<String>>) {
        if matches!(
            node.kind,
            Kind::Closure | Kind::Block | Kind::Branch | Kind::Loop
        ) {
            return;
        }
        if node.kind == Kind::Op
            && matches!(node.name(), "==" | "!=" | "===" | "!==")
            && node.children.len() == 2
        {
            let a = strip_ref(&node.children[0]);
            let b = strip_ref(&node.children[1]);
            for (expr, lit_node) in [(a, b), (b, a)] {
                let Some(lit) = short_string_lit(lit_node) else {
                    continue;
                };
                let cur = unwrap_string_view(expr, self.methods);
                if let Some(field) = self.code.index.item(cur.symbol.as_deref())
                    && self.string_fields.contains_key(&field)
                {
                    by_field.entry(field).or_default().insert(lit);
                }
            }
            return;
        }
        for child in &node.children {
            self.collect_expr_lits(child, by_field);
        }
    }
}

fn unwrap_string_view<'a>(node: &'a Node, methods: &Methods) -> &'a Node {
    if node.kind == Kind::Call
        && node.children.len() == 1
        && let Some(callee) = node.children.first()
        && callee.kind == Kind::Field
        && methods.borrows.contains(&callee.name())
        && let Some(recv) = callee.children.first()
    {
        return strip_ref(recv);
    }
    node
}

fn short_string_lit(node: &Node) -> Option<String> {
    if node.kind != Kind::Lit {
        return None;
    }
    let raw = node.name();
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .or_else(|| raw.strip_prefix("r\"").and_then(|s| s.strip_suffix('"')))
        .or_else(|| raw.strip_prefix("r#\"").and_then(|s| s.strip_suffix("\"#")))?;
    if inner.is_empty() || inner.len() > 40 || inner.chars().any(char::is_whitespace) {
        return None;
    }
    Some(format!("\"{inner}\""))
}

fn assigned_string_lit(rhs: &Node) -> Option<String> {
    if let Some(lit) = short_string_lit(rhs) {
        return Some(lit);
    }
    if rhs.kind == Kind::Call && !rhs.children.is_empty() {
        let c0 = &rhs.children[0];
        if c0.kind == Kind::Field
            && let Some(recv) = c0.children.first()
            && let Some(lit) = short_string_lit(recv)
        {
            return Some(lit);
        }
        if rhs.children.len() == 2
            && let Some(lit) = short_string_lit(&rhs.children[1])
        {
            return Some(lit);
        }
    }
    None
}

fn unwrap_single_block(node: &Node) -> &Node {
    if node.kind == Kind::Block && node.children.len() == 1 {
        &node.children[0]
    } else {
        node
    }
}
