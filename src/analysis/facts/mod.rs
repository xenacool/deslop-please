//! Focused structural facts extracted once from `ir::Workspace` and `Code`
//! for the compositional lints.

mod bounds;
mod dispatch;
mod distributive;
mod exploded;
mod products;
mod states;
mod stringly;

pub use bounds::FieldValidationFact;
pub use dispatch::{DispatcherFact, StaticDispatchCallFact};
pub use distributive::VariantFieldFact;
pub use exploded::ExplodedCallFact;
pub use products::{CoKeyedGroupFact, ContainerKind};
pub use states::{CouplingKind, StatePairEvent};
pub use stringly::StringFieldFacts;
#[cfg(test)]
pub use stringly::StringFieldLitFact;

use super::code::Code;
use super::{ItemId, Program, lang};
use crate::ir::{self, Form, Kind, Node, Type};

#[derive(Debug, Default)]
pub struct Facts {
    pub variant_fields: Vec<VariantFieldFact>,
    pub co_keyed_groups: Vec<CoKeyedGroupFact>,
    pub state_pairs: Vec<StatePairEvent>,
    pub dispatchers: Vec<DispatcherFact>,
    pub static_dispatch_calls: Vec<StaticDispatchCallFact>,
    pub exploded_calls: Vec<ExplodedCallFact>,
    pub field_validations: Vec<FieldValidationFact>,
    pub string_fields: StringFieldFacts,
}

pub(super) fn extract(workspace: &ir::Workspace, program: &Program, code: &Code<'_>) -> Facts {
    let (dispatchers, static_dispatch_calls) = dispatch::extract(workspace, program, code);
    Facts {
        variant_fields: distributive::extract(workspace, program),
        co_keyed_groups: products::extract(workspace, program, code),
        state_pairs: states::extract(workspace, program, code),
        dispatchers,
        static_dispatch_calls,
        exploded_calls: exploded::extract(program, code),
        field_validations: bounds::extract(workspace, program, code),
        string_fields: stringly::extract(workspace, program, code),
    }
}

fn is_test_def(program: &Program, def: &ir::Def, item_id: ItemId) -> bool {
    let item = &program.items[item_id.index()];
    def.test
        || program.tree.is_test(item.owner)
        || item
            .file
            .is_some_and(|file| program.files[file.index()].test)
}

fn strip_ref(mut node: &Node) -> &Node {
    while matches!(node.kind, Kind::Ref | Kind::Deref)
        && let Some(inner) = node.children.first()
    {
        node = inner;
    }
    node
}

fn peel_ref_type(mut ty: &Type) -> &Type {
    while matches!(ty.form, Some(Form::Reference | Form::MutableReference)) {
        let Some(inner) = ty.args.iter().rfind(|arg| arg.form != Some(Form::Lifetime)) else {
            break;
        };
        ty = inner;
    }
    ty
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
