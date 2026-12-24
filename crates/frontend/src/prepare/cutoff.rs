use std::collections::BTreeMap;

use sqlws_ir::{RelationalExpression as Plan, VerificationBound};

use super::{DeclaredLaw, ResolvedBound};
use crate::error::FrontendError;
use crate::span::TextSpan;

pub(super) fn check(
    laws: &[DeclaredLaw<'_>],
    query: &Plan,
    references: &BTreeMap<String, Plan>,
    ResolvedBound { bound, source }: ResolvedBound,
    statement: TextSpan,
) -> Result<(), FrontendError> {
    let Some(&first) = laws.first() else { return Ok(()) };
    let comparisons = laws.iter().flat_map(|&law| {
        law.call
            .references()
            .filter_map(move |path| references.get(path).map(|plan| (law, Some(path), plan)))
    });
    let mut required = bound;
    let mut error = None;
    for (law, path, plan) in std::iter::once((first, None, query)).chain(comparisons) {
        let span = law.span.unwrap_or(statement);
        for node in plan.nodes() {
            let Plan::Limit { input, limit } = node else { continue };
            let next = required_bound(input, limit.count, required);
            if next == Some(required) {
                continue;
            }
            let diagnostic = FrontendError::InsufficientCutoffBound {
                law: law.call.law().clone(),
                reference: path.map(str::to_owned),
                cutoff: limit.into(),
                bound,
                bound_source: source,
                required: next,
                span,
            };
            let Some(next) = next else { return Err(diagnostic) };
            required = next;
            error = Some(diagnostic);
        }
    }
    error.map_or(Ok(()), Err)
}

/// The first sufficient bound at or above `bound`, or `None` if it exceeds the platform maximum.
fn required_bound(input: &Plan, count: u64, bound: VerificationBound) -> Option<VerificationBound> {
    let sufficient =
        |n| VerificationBound::new(n).is_some_and(|b| input.max_rows_at(b) > u128::from(count));
    let mut low = bound.get();
    if count == 0 || sufficient(low) || input.max_rows().is_some_and(|rows| rows <= count) {
        return Some(bound);
    }
    // SQL: More than count + 1 rows per scan cannot enable a new cutoff at this count.
    let mut high = usize::try_from(count.saturating_add(1)).unwrap_or(usize::MAX);
    if !sufficient(high) {
        return None;
    }
    while high - low > 1 {
        let mid = low.midpoint(high);
        if sufficient(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    VerificationBound::new(high)
}
