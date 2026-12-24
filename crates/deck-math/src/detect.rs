//! Tells calculations from everything else that is typed into a palette.

use crate::error::MathErrorKind;
use crate::parser::{Ast, Node, RawUnit, Target, UnaryOp};
use crate::session::Session;

/// The input counts as math if it parses, calculates something, and either works or fails for a reason
/// worth showing.
pub(crate) fn is_math_like(session: &Session, input: &str) -> bool {
    let (ast, result) = session.run(input);
    let Some(ast) = ast else {
        // Parsing fails on `ans` only when it has no value yet.
        return result.is_err_and(|error| error.kind == MathErrorKind::NoAnswer)
            && input.chars().any(|c| "+-*/^%".contains(c));
    };
    if ast.assign.is_some() {
        return result.is_ok();
    }
    if is_plain_value(&ast) || converts_to_itself(&ast) {
        return false;
    }
    if !input.contains(|c: char| c.is_ascii_digit()) {
        // Words are math only when they are linked by something explicit: `pi * e`, not `s m`.
        return result.is_ok() && !ast.nodes.iter().any(|(node, _)| is_juxtaposed(node));
    }
    match result {
        Ok(_) => true,
        Err(error) => match error.kind {
            MathErrorKind::DivisionByZero
            | MathErrorKind::Domain
            | MathErrorKind::Overflow
            | MathErrorKind::NoRate
            | MathErrorKind::InvalidDate => true,
            // `10 km in kg` is a question with a mistake in it, `c++ 20` is not one.
            MathErrorKind::UnitMismatch => {
                matches!(ast.nodes.last(), Some((Node::Convert(..), _)))
            }
            _ => false,
        },
    }
}

fn is_juxtaposed(node: &Node) -> bool {
    matches!(
        node,
        Node::Binary { implicit: true, .. } | Node::Call { parens: false, .. } | Node::Scale(..)
    )
}

/// Whether a unit without a number is converted to the same unit, as in `day to day`.
fn converts_to_itself(ast: &Ast) -> bool {
    let mut id = ast.nodes.len().saturating_sub(1);
    let mut target: Option<&RawUnit> = None;
    loop {
        match &ast.nodes[id].0 {
            Node::Convert(inner, Target::Units(units))
                if units.len() == 1 && target.is_none_or(|target| *target == units[0]) =>
            {
                target = Some(&units[0]);
                id = *inner;
            }
            Node::Unit(unit) => return target == Some(unit),
            _ => return false,
        }
    }
}

/// Whether the result is what was typed, like `42`, `-5`, `10 km` or `2026-12-24`.
fn is_plain_value(ast: &Ast) -> bool {
    let mut id = ast.nodes.len().saturating_sub(1);
    loop {
        id = match &ast.nodes[id].0 {
            Node::Scale(inner, _)
            | Node::Unary(UnaryOp::Neg | UnaryOp::Plus | UnaryOp::Percent, inner) => *inner,
            // `round 2`, `floor 3` are words and a number.
            Node::Call {
                func,
                parens: false,
                ..
            } => return func.keeps_unit(),
            Node::Number { based, .. } => return !based,
            Node::Constant(_)
            | Node::Stored(_)
            | Node::Unit(_)
            | Node::Compound(_)
            | Node::Now
            | Node::Today(_)
            | Node::Date { .. }
            | Node::Time(..) => return true,
            _ => return false,
        };
    }
}
