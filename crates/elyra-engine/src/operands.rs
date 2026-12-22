//! The operands of an expression: the expressions directly inside it, in the
//! order they are written. A walk over expressions takes its next step here,
//! so that they agree on which forms an aggregate or a subquery can stand in.

use sqlparser::ast::{Expr, FunctionArg, FunctionArgExpr, FunctionArguments};

macro_rules! operands {
    ($expr:expr, $iter:ident, $deref:ident, $($borrow:tt)+) => {
        Some(match $expr {
            Expr::Nested(e)
            | Expr::Collate { expr: e, .. }
            | Expr::UnaryOp { expr: e, .. }
            | Expr::Cast { expr: e, .. }
            | Expr::Convert { expr: e, .. }
            | Expr::Ceil { expr: e, .. }
            | Expr::Floor { expr: e, .. }
            | Expr::Extract { expr: e, .. }
            | Expr::IsNull(e)
            | Expr::IsNotNull(e)
            | Expr::IsTrue(e)
            | Expr::IsNotTrue(e)
            | Expr::IsFalse(e)
            | Expr::IsNotFalse(e)
            | Expr::IsUnknown(e)
            | Expr::IsNotUnknown(e) => vec![$($borrow)+ **e],
            Expr::Interval(interval) => vec![$($borrow)+ *interval.value],
            Expr::BinaryOp { left, right, .. }
            | Expr::IsDistinctFrom(left, right)
            | Expr::IsNotDistinctFrom(left, right)
            | Expr::Like {
                expr: left,
                pattern: right,
                ..
            }
            | Expr::ILike {
                expr: left,
                pattern: right,
                ..
            }
            | Expr::RLike {
                expr: left,
                pattern: right,
                ..
            }
            | Expr::Position {
                expr: left,
                r#in: right,
            } => vec![$($borrow)+ **left, $($borrow)+ **right],
            Expr::Between {
                expr, low, high, ..
            } => vec![$($borrow)+ **expr, $($borrow)+ **low, $($borrow)+ **high],
            Expr::InList { expr, list, .. } => {
                std::iter::once($($borrow)+ **expr).chain(list).collect()
            }
            Expr::Tuple(items) => items.$iter().collect(),
            Expr::Substring {
                expr,
                substring_from,
                substring_for,
                ..
            } => std::iter::once($($borrow)+ **expr)
                .chain(substring_from.$deref())
                .chain(substring_for.$deref())
                .collect(),
            Expr::Trim {
                expr,
                trim_what,
                trim_characters,
                ..
            } => trim_what
                .$deref()
                .into_iter()
                .chain(std::iter::once($($borrow)+ **expr))
                .chain(trim_characters.$iter().flatten())
                .collect(),
            Expr::Function(f) => match $($borrow)+ f.args {
                FunctionArguments::List(list) => list
                    .args
                    .$iter()
                    .filter_map(|a| match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                        | FunctionArg::Named {
                            arg: FunctionArgExpr::Expr(e),
                            ..
                        } => Some(e),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            Expr::Case {
                operand,
                conditions,
                results,
                else_result,
            } => operand
                .$deref()
                .into_iter()
                .chain(conditions)
                .chain(results)
                .chain(else_result.$deref())
                .collect(),
            _ => return None,
        })
    };
}

/// The operands of `expr`; `None` for a form that has none, and for a
/// subquery, whose expressions are its own.
pub(crate) fn of(expr: &Expr) -> Option<Vec<&Expr>> {
    operands!(expr, iter, as_deref, &)
}

/// [`of`], to change in place.
pub(crate) fn of_mut(expr: &mut Expr) -> Option<Vec<&mut Expr>> {
    operands!(expr, iter_mut, as_deref_mut, &mut)
}
