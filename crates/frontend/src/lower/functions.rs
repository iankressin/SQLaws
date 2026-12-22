use sqlparser::ast::{Function, FunctionArguments, ObjectName, ObjectNamePart, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::AggFunc;

use super::range::RangeType;
use super::{Lowerer, Result};
use crate::Dialect;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Duplicates {
    Rejected,
    AllOnly,
    Counted,
    // SQL: The extremum of a group is the same with or without its duplicates.
    Ignored,
}

const AGGREGATES: [(&str, AggFunc, Duplicates); 5] = [
    ("count", AggFunc::Count, Duplicates::Counted),
    ("sum", AggFunc::Sum, Duplicates::Rejected),
    ("avg", AggFunc::Avg, Duplicates::AllOnly),
    ("min", AggFunc::Min, Duplicates::Ignored),
    ("max", AggFunc::Max, Duplicates::Ignored),
];

const CLOCK_FUNCTIONS: &str = "now current_timestamp current_date current_time localtimestamp \
    localtime transaction_timestamp statement_timestamp clock_timestamp timeofday";

const RANGE_CONSTRUCTORS: [(&str, RangeType); 3] = [
    ("daterange", RangeType::DateRange),
    ("tsrange", RangeType::TsRange),
    ("tstzrange", RangeType::TstzRange),
];

pub(super) fn aggregate_named(name: &str) -> Option<(AggFunc, Duplicates)> {
    let name = name.to_ascii_lowercase();
    let (_, func, duplicates) = AGGREGATES.iter().find(|(known, ..)| *known == name)?;
    Some((*func, *duplicates))
}

pub(super) fn calls_aggregate(func: &Function) -> bool {
    let name = func.name.0.last().and_then(ObjectNamePart::as_ident);
    name.is_some_and(|name| aggregate_named(&name.value).is_some())
}

pub(super) fn supported_aggregates(dialect: Dialect) -> String {
    let names: Vec<_> = AGGREGATES
        .iter()
        .filter(|(_, func, _)| dialect.accepts_aggregate(*func))
        .map(|(_, func, _)| func.name())
        .collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

pub(super) fn range_type_named(dialect: Dialect, name: &ObjectName) -> Option<RangeType> {
    let [ObjectNamePart::Identifier(ident)] = name.0.as_slice() else { return None };
    let name = dialect.normalize(ident);
    RANGE_CONSTRUCTORS.iter().find(|(known, _)| *known == name).map(|(_, range_type)| *range_type)
}

fn clock_function_name(func: &Function) -> Option<String> {
    let name = func.name.0.last()?.as_ident()?.value.to_ascii_lowercase();
    CLOCK_FUNCTIONS.split_ascii_whitespace().any(|clock| clock == name).then_some(name)
}

impl Lowerer<'_> {
    pub(super) fn reject_clock_function(&self, func: &Function, span: Span) -> Result<()> {
        let Some(name) = clock_function_name(func) else { return Ok(()) };
        Err(self.unsupported(format!("`{name}`, which depends on the current time"), span))
    }

    pub(super) fn reject_call_modifiers(
        &self,
        func: &Function,
        rejected_filter: Option<&str>,
    ) -> Result<()> {
        let Function {
            name: _,
            uses_odbc_syntax,
            parameters,
            args: _,
            within_group,
            filter,
            null_treatment,
            over,
        } = func;
        let span = func.span();
        let has_parameters = match parameters {
            FunctionArguments::None => false,
            FunctionArguments::Subquery(_) | FunctionArguments::List(_) => true,
        };
        let clauses = [
            ((*uses_odbc_syntax).then_some(span), "ODBC function syntax"),
            (over.is_some().then_some(span), "window function (OVER)"),
            (
                filter.as_ref().and(rejected_filter).map(|_| span),
                rejected_filter.unwrap_or_default(),
            ),
            ((!within_group.is_empty()).then_some(span), "WITHIN GROUP clause"),
            (null_treatment.is_some().then_some(span), "IGNORE/RESPECT NULLS clause"),
            (has_parameters.then_some(span), "parametric function"),
        ];
        self.reject_clauses(span, clauses)
    }
}

#[cfg(test)]
mod tests {
    use sqlws_ir::AggFunc;

    use super::{AGGREGATES, aggregate_named};

    #[test]
    fn every_agg_func_variant_is_registered_in_aggregates_table() {
        let all = [AggFunc::Count, AggFunc::Sum, AggFunc::Avg, AggFunc::Min, AggFunc::Max];
        let index = |func: AggFunc| match func {
            AggFunc::Count => 0,
            AggFunc::Sum => 1,
            AggFunc::Avg => 2,
            AggFunc::Min => 3,
            AggFunc::Max => 4,
        };
        for func in all {
            assert_eq!(all.get(index(func)), Some(&func));
            let entry = AGGREGATES.iter().find(|(_, registered, _)| *registered == func);
            let (sql_name, _, _) = entry.unwrap_or_else(|| {
                panic!("AggFunc::{func:?} is missing from AGGREGATES in lower/functions.rs")
            });
            assert_eq!(sql_name.to_ascii_uppercase(), func.name());
            assert!(aggregate_named(sql_name).is_some());
        }
        assert_eq!(AGGREGATES.len(), all.len());
    }
}
