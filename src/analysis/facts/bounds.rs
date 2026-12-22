//! Exported field refinement checks (bound-matched clamps and finiteness checks),
//! for `parse-bypass`.

use std::collections::HashMap;

use super::{is_test_def, strip_ref};
use crate::analysis::access::Methods;
use crate::analysis::code::{Code, Place};
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, NodeId, Program};
use crate::ir::{self, DefKind, Kind, Node};

/// A refinement call (`.clamp(lo, hi)` / `.is_finite()`) on an exported field
/// of `owner`, with its canonical validation key so only matching bounds pair up.
#[derive(Debug, Clone)]
pub struct FieldValidationFact {
    pub field: ItemId,
    pub owner: ItemId,
    pub validator: &'static str,
    pub validation_key: String,
    pub inside_owner: bool,
    pub holder: Option<ItemId>,
    pub module: NodeId,
    pub file: FileId,
    pub line: u32,
}

pub(super) fn extract(
    workspace: &ir::Workspace,
    program: &Program,
    code: &Code<'_>,
) -> Vec<FieldValidationFact> {
    let mut exported_fields: HashMap<ItemId, ItemId> = HashMap::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Field || !def.exported || is_test_def(program, def, item_id) {
            continue;
        }
        if let Some(owner) = program.items[at].parent
            && program.items[owner.index()].kind == ItemKind::Type
        {
            exported_fields.insert(item_id, owner);
        }
    }
    if exported_fields.is_empty() {
        return Vec::new();
    }

    let mut facts = Vec::new();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        let methods = lang::methods(place.language);
        if methods.clamps.is_empty() && methods.finite_checks.is_empty() {
            continue;
        }
        let holder_type = place
            .holder
            .and_then(|holder| program.items[holder.index()].parent);
        let validator = Validator {
            place,
            file,
            holder_type,
            code,
            exported_fields: &exported_fields,
            methods,
        };
        for root in &place.nodes {
            lang::walk(root, &mut |node, _| {
                if node.kind == Kind::Call {
                    validator.check(node, &mut facts);
                }
            });
        }
    }
    facts
}

struct Validator<'a> {
    place: &'a Place<'a>,
    file: FileId,
    holder_type: Option<ItemId>,
    code: &'a Code<'a>,
    exported_fields: &'a HashMap<ItemId, ItemId>,
    methods: &'a Methods,
}

impl<'a> Validator<'a> {
    fn check(&self, node: &Node, out: &mut Vec<FieldValidationFact>) {
        let Some(callee) = node.children.first() else {
            return;
        };
        if callee.kind != Kind::Field {
            return;
        }
        let name = callee.name();
        let (validator, validation_key) =
            if let Some(&v) = self.methods.finite_checks.iter().find(|&&m| m == name) {
                if node.children.len() != 1 {
                    return;
                }
                (v, "finite".to_owned())
            } else if let Some(&v) = self.methods.clamps.iter().find(|&&m| m == name) {
                if node.children.len() != 3 {
                    return;
                }
                let Some(lo) = canonical_bound(&node.children[1], self.code) else {
                    return;
                };
                let Some(hi) = canonical_bound(&node.children[2], self.code) else {
                    return;
                };
                (v, format!("clamp:{lo},{hi}"))
            } else {
                return;
            };

        let Some(recv) = callee.children.first().map(strip_ref) else {
            return;
        };
        let Some(field) = self.code.index.item(recv.symbol.as_deref()) else {
            return;
        };
        let Some(&owner) = self.exported_fields.get(&field) else {
            return;
        };
        out.push(FieldValidationFact {
            field,
            owner,
            validator,
            validation_key,
            inside_owner: self.holder_type == Some(owner),
            holder: self.place.holder,
            module: self.place.from,
            file: self.file,
            line: node.line,
        });
    }
}

fn canonical_bound(mut node: &Node, code: &Code<'_>) -> Option<String> {
    for _ in 0..4 {
        if matches!(node.kind, Kind::Ref | Kind::Deref | Kind::View)
            && let Some(inner) = node.children.first()
        {
            node = inner;
        } else {
            break;
        }
    }
    if node.kind == Kind::Op
        && matches!(node.name(), "-" | "+")
        && let [inner] = node.children.as_slice()
    {
        let inner = strip_ref(inner);
        if inner.kind == Kind::Lit {
            return canonical_numeric_lit(&format!("{}{}", node.name(), inner.name()));
        }
        let base = canonical_bound(inner, code)?;
        return if node.name() == "-" {
            Some(format!("neg:{base}"))
        } else {
            Some(base)
        };
    }
    if node.kind == Kind::Other
        && node.name() == "negative_literal"
        && let [inner] = node.children.as_slice()
        && inner.kind == Kind::Lit
    {
        return canonical_numeric_lit(&format!("-{}", inner.name()));
    }
    match node.kind {
        Kind::Lit => canonical_numeric_lit(node.name()),
        Kind::Field | Kind::Name => {
            if let Some(item) = code.index.item(node.symbol.as_deref()) {
                return Some(format!("item:{}", item.index()));
            }
            if let Some(sym) = node.symbol.as_deref() {
                return Some(format!("ext:{sym}"));
            }
            if node.kind == Kind::Name && is_constant_like_name(node.name()) {
                return Some(format!("const:{}", node.name()));
            }
            None
        }
        _ => None,
    }
}

fn is_constant_like_name(name: &str) -> bool {
    let leaf = lang::last(name);
    !leaf.is_empty()
        && leaf.chars().any(|c| c.is_ascii_uppercase())
        && leaf
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn canonical_numeric_lit(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r.trim_start())
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r.trim_start())
    } else {
        (false, trimmed)
    };
    let clean: String = rest.chars().filter(|&c| c != '_').collect();
    if clean.is_empty() {
        return None;
    }
    const INT_SUFFIXES: &[&str] = &[
        "usize", "isize", "u128", "i128", "u64", "i64", "u32", "i32", "u16", "i16", "u8", "i8",
    ];
    const ALL_SUFFIXES: &[&str] = &[
        "f64", "f32", "usize", "isize", "u128", "i128", "u64", "i64", "u32", "i32", "u16", "i16",
        "u8", "i8",
    ];

    let radix_body = clean
        .strip_prefix("0x")
        .or_else(|| clean.strip_prefix("0X"))
        .map(|d| (16u32, d))
        .or_else(|| {
            clean
                .strip_prefix("0b")
                .or_else(|| clean.strip_prefix("0B"))
                .map(|d| (2u32, d))
        })
        .or_else(|| {
            clean
                .strip_prefix("0o")
                .or_else(|| clean.strip_prefix("0O"))
                .map(|d| (8u32, d))
        });

    if let Some((radix, body)) = radix_body {
        let digits = INT_SUFFIXES
            .iter()
            .find_map(|suf| body.strip_suffix(suf))
            .unwrap_or(body);
        let mag = u128::from_str_radix(digits, radix).ok()?;
        let val = signed_i128(neg, mag)?;
        return Some(format!("int:{val}"));
    }

    let body = ALL_SUFFIXES
        .iter()
        .find_map(|suf| clean.strip_suffix(suf))
        .unwrap_or(clean.as_str());
    if !body.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if !body.contains(['.', 'e', 'E']) {
        let mag = body.parse::<u128>().ok()?;
        let val = signed_i128(neg, mag)?;
        return Some(format!("int:{val}"));
    }
    let parsed = body.parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let val = if neg { -parsed } else { parsed };
    let val = if val == 0.0 { 0.0 } else { val };
    if val.fract() == 0.0 && val.abs() <= 9_007_199_254_740_992.0 {
        Some(format!("int:{}", val as i64))
    } else {
        Some(format!("flt:{:016x}", val.to_bits()))
    }
}

fn signed_i128(neg: bool, mag: u128) -> Option<i128> {
    if !neg {
        i128::try_from(mag).ok()
    } else if mag == (i128::MAX as u128) + 1 {
        Some(i128::MIN)
    } else {
        i128::try_from(mag).ok().map(|v| -v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_numeric_lit_normalizes_equivalent_bounds_and_distinguishes_intervals() {
        assert_eq!(canonical_numeric_lit("0"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("0u8"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("0_i32"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("0."), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("0.0"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("0.0_f32"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("-0.0"), Some("int:0".into()));
        assert_eq!(canonical_numeric_lit("1.0"), Some("int:1".into()));
        assert_eq!(canonical_numeric_lit("1_f64"), Some("int:1".into()));
        assert_eq!(canonical_numeric_lit("0xff"), Some("int:255".into()));
        assert_eq!(canonical_numeric_lit("0b1010"), Some("int:10".into()));
        assert_eq!(canonical_numeric_lit("0o10"), Some("int:8".into()));
        assert_eq!(canonical_numeric_lit("-1.0"), Some("int:-1".into()));
        assert_eq!(
            canonical_numeric_lit("0.5_f32"),
            canonical_numeric_lit("0.5")
        );
        assert_ne!(canonical_numeric_lit("7"), canonical_numeric_lit("100"));
        assert_eq!(canonical_numeric_lit("not_a_number"), None);
    }
}
