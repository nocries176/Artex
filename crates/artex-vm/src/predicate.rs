//! Isolated syntactic predicate for the revision-4.4 fixed-prefix policy.
//!
//! v1 has no prefix-staging state or opcodes: an open call/return range is
//! always the complete list, so a fixed value before an open final expansion
//! cannot share the consumer's exact open base. This module implements the
//! pure classifier from `docs/vm-design.md` §5.3.3/§25 over a minimal
//! expression-list representation. It performs no AST lowering, register
//! allocation, selection or transformation; those remain later milestones.

/// Structured fallback reason mandated by §5.3.3 and §9.6.
pub const FIXED_PREFIX_BEFORE_OPEN_EXPANSION: &str = "fixed_prefix_before_open_expansion";

/// The expression-list context being classified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpressionListContext {
    /// An ordinary call's argument list, without an implicit receiver.
    OrdinaryCall,
    /// A method call's argument list, including its implicit `self` receiver.
    MethodCall,
    /// A `return` expression list.
    Return,
    /// A table-constructor field list (fixed fields live in the table).
    TableConstructor,
    /// Assignment, local declaration or generic-`for` destination list, which
    /// adjusts to a statically known destination count.
    FixedDestination,
}

/// One minimal expression-list entry, classified by whether it expands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpressionForm {
    /// Any fixed single-value expression, or a parenthesized expression not
    /// separately distinguished below.
    Fixed,
    /// A parenthesized call such as `(g())`, forced to one value.
    ParenthesizedCall,
    /// A parenthesized vararg such as `(...)`, forced to one value.
    ParenthesizedVararg,
    /// An unparenthesized call or method call, open when final.
    OpenCall,
    /// An unparenthesized `...`, open when final.
    OpenVararg,
}

impl ExpressionForm {
    /// Whether this entry expands to an open multi-value range when it is the
    /// final entry of a list. Parenthesized forms are always fixed.
    pub const fn is_open(self) -> bool {
        matches!(self, Self::OpenCall | Self::OpenVararg)
    }
}

/// Whether this list has a fixed prefix before an open final expansion and
/// therefore must fall back whole-subtree.
///
/// The method-call implicit `self` receiver always counts as a fixed prefix,
/// even when the explicit argument list has only the open final expression.
pub fn has_fixed_prefix_before_open_expansion(
    context: ExpressionListContext,
    expressions: &[ExpressionForm],
) -> bool {
    let Some(last) = expressions.last() else {
        return false;
    };
    if !last.is_open() {
        return false;
    }
    match context {
        ExpressionListContext::OrdinaryCall | ExpressionListContext::Return => {
            expressions.len() > 1
        }
        ExpressionListContext::MethodCall => true,
        ExpressionListContext::TableConstructor | ExpressionListContext::FixedDestination => false,
    }
}

/// Return the structured fallback reason when the list must not be lowered as
/// a prefix-free open list, or `None` when it is allowed.
pub fn fixed_prefix_fallback_reason(
    context: ExpressionListContext,
    expressions: &[ExpressionForm],
) -> Option<&'static str> {
    has_fixed_prefix_before_open_expansion(context, expressions)
        .then_some(FIXED_PREFIX_BEFORE_OPEN_EXPANSION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExpressionForm::*;
    use ExpressionListContext::*;

    #[test]
    fn ordinary_call_accepts_only_prefix_free_open_lists() {
        assert!(!has_fixed_prefix_before_open_expansion(OrdinaryCall, &[]));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[Fixed]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[Fixed, Fixed]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[OpenCall]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[OpenVararg]
        ));
        // Parenthesized final expressions are fixed, not open.
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[Fixed, ParenthesizedCall]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[Fixed, ParenthesizedVararg]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            OrdinaryCall,
            &[OpenCall]
        ));

        for forms in [
            &[Fixed, OpenCall][..],
            &[Fixed, OpenVararg][..],
            &[Fixed, Fixed, OpenCall][..],
            &[OpenCall, OpenCall][..],
            &[ParenthesizedCall, OpenCall][..],
        ] {
            assert_eq!(
                fixed_prefix_fallback_reason(OrdinaryCall, forms),
                Some(FIXED_PREFIX_BEFORE_OPEN_EXPANSION),
                "ordinary call list {forms:?}"
            );
        }
    }

    #[test]
    fn method_receiver_self_is_always_a_fixed_prefix_before_open_expansion() {
        assert!(!has_fixed_prefix_before_open_expansion(MethodCall, &[]));
        assert!(!has_fixed_prefix_before_open_expansion(
            MethodCall,
            &[Fixed]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            MethodCall,
            &[Fixed, Fixed]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            MethodCall,
            &[ParenthesizedCall]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            MethodCall,
            &[Fixed, ParenthesizedVararg]
        ));

        for forms in [
            &[OpenCall][..],
            &[Fixed, OpenCall][..],
            &[OpenVararg][..],
            &[Fixed, OpenVararg][..],
        ] {
            assert_eq!(
                fixed_prefix_fallback_reason(MethodCall, forms),
                Some(FIXED_PREFIX_BEFORE_OPEN_EXPANSION),
                "method call list {forms:?}"
            );
        }
    }

    #[test]
    fn return_list_accepts_single_open_expansion_and_rejects_fixed_prefix() {
        assert!(!has_fixed_prefix_before_open_expansion(Return, &[]));
        assert!(!has_fixed_prefix_before_open_expansion(Return, &[Fixed]));
        assert!(!has_fixed_prefix_before_open_expansion(
            Return,
            &[Fixed, Fixed]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(Return, &[OpenCall]));
        assert!(!has_fixed_prefix_before_open_expansion(
            Return,
            &[OpenVararg]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            Return,
            &[Fixed, ParenthesizedCall]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            Return,
            &[Fixed, ParenthesizedVararg]
        ));

        for forms in [
            &[Fixed, OpenCall][..],
            &[Fixed, OpenVararg][..],
            &[Fixed, Fixed, OpenCall][..],
            &[Fixed, Fixed, OpenVararg][..],
            &[OpenCall, OpenCall][..],
        ] {
            assert_eq!(
                fixed_prefix_fallback_reason(Return, forms),
                Some(FIXED_PREFIX_BEFORE_OPEN_EXPANSION),
                "return list {forms:?}"
            );
        }
    }

    #[test]
    fn table_constructors_and_fixed_destinations_are_unaffected() {
        // `{1, 2, g()}` and `{1, 2, ...}` use SETLIST with fixed fields
        // already in the table; they are not a register prefix.
        for forms in [
            &[Fixed, Fixed, OpenCall][..],
            &[Fixed, Fixed, OpenVararg][..],
            &[OpenCall][..],
        ] {
            assert!(!has_fixed_prefix_before_open_expansion(
                TableConstructor,
                forms
            ));
            assert!(!has_fixed_prefix_before_open_expansion(
                FixedDestination,
                forms
            ));
        }
        // Parenthesized final expressions remain fixed too.
        assert!(!has_fixed_prefix_before_open_expansion(
            TableConstructor,
            &[Fixed, ParenthesizedCall]
        ));
        assert!(!has_fixed_prefix_before_open_expansion(
            FixedDestination,
            &[Fixed, ParenthesizedVararg]
        ));
    }

    #[test]
    fn reason_is_only_reported_for_excluded_lists() {
        assert_eq!(
            fixed_prefix_fallback_reason(OrdinaryCall, &[OpenCall]),
            None
        );
        assert_eq!(
            fixed_prefix_fallback_reason(OrdinaryCall, &[Fixed, OpenCall]),
            Some("fixed_prefix_before_open_expansion")
        );
    }
}
