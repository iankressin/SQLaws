use sqlparser::ast::{Function, FunctionArguments, ObjectName, ObjectNamePart, Spanned};
use sqlparser::tokenizer::Span;
use sqlws_ir::AggFunc;

use super::parse::normalize_ident;
use super::range::RangeType;
use super::{Lowerer, Result};

/// How an aggregate treats an `ALL` or `DISTINCT` modifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Duplicates {
    Rejected,
    AllOnly,
    Counted,
    // The extremum of a group is the same with or without its duplicates.
    Ignored,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SqlFunction {
    Aggregate(AggFunc, Duplicates),
    Clock,
    RangeConstructor(RangeType),
}

const FUNCTIONS: [(&str, SqlFunction); 18] = [
    ("count", SqlFunction::Aggregate(AggFunc::Count, Duplicates::Counted)),
    ("sum", SqlFunction::Aggregate(AggFunc::Sum, Duplicates::Rejected)),
    ("avg", SqlFunction::Aggregate(AggFunc::Avg, Duplicates::AllOnly)),
    ("min", SqlFunction::Aggregate(AggFunc::Min, Duplicates::Ignored)),
    ("max", SqlFunction::Aggregate(AggFunc::Max, Duplicates::Ignored)),
    ("now", SqlFunction::Clock),
    ("current_timestamp", SqlFunction::Clock),
    ("current_date", SqlFunction::Clock),
    ("current_time", SqlFunction::Clock),
    ("localtimestamp", SqlFunction::Clock),
    ("localtime", SqlFunction::Clock),
    ("transaction_timestamp", SqlFunction::Clock),
    ("statement_timestamp", SqlFunction::Clock),
    ("clock_timestamp", SqlFunction::Clock),
    ("timeofday", SqlFunction::Clock),
    ("daterange", SqlFunction::RangeConstructor(RangeType::DateRange)),
    ("tsrange", SqlFunction::RangeConstructor(RangeType::TsRange)),
    ("tstzrange", SqlFunction::RangeConstructor(RangeType::TstzRange)),
];

fn lookup(lowercase_name: &str) -> Option<SqlFunction> {
    FUNCTIONS.iter().find(|(name, _)| *name == lowercase_name).map(|(_, function)| *function)
}

pub(super) fn aggregate_named(name: &str) -> Option<(AggFunc, Duplicates)> {
    match lookup(&name.to_ascii_lowercase())? {
        SqlFunction::Aggregate(func, duplicates) => Some((func, duplicates)),
        SqlFunction::Clock | SqlFunction::RangeConstructor(_) => None,
    }
}

pub(super) fn supported_aggregates() -> String {
    let names: Vec<_> = FUNCTIONS
        .iter()
        .filter_map(|(_, function)| match function {
            SqlFunction::Aggregate(func, _) => Some(func.name()),
            SqlFunction::Clock | SqlFunction::RangeConstructor(_) => None,
        })
        .collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The range type whose constructor function, and type, is called `name`.
pub(super) fn range_type_named(name: &ObjectName) -> Option<RangeType> {
    let [ObjectNamePart::Identifier(ident)] = name.0.as_slice() else {
        return None;
    };
    match lookup(&normalize_ident(ident))? {
        SqlFunction::RangeConstructor(range_type) => Some(range_type),
        SqlFunction::Aggregate(..) | SqlFunction::Clock => None,
    }
}

fn clock_function_name(func: &Function) -> Option<String> {
    let name = func.name.0.last()?.as_ident()?.value.to_ascii_lowercase();
    (lookup(&name)? == SqlFunction::Clock).then_some(name)
}

impl Lowerer<'_> {
    pub(super) fn reject_clock_function(&self, func: &Function, span: Span) -> Result<()> {
        let Some(name) = clock_function_name(func) else {
            return Ok(());
        };
        let construct = format!("`{name}`, which depends on the current time");
        Err(self.unsupported(construct, span))
    }

    pub(super) fn reject_call_modifiers(
        &self,
        func: &Function,
        filter_construct: &str,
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
            (filter.is_some().then_some(span), filter_construct),
            ((!within_group.is_empty()).then_some(span), "WITHIN GROUP clause"),
            (null_treatment.is_some().then_some(span), "IGNORE/RESPECT NULLS clause"),
            (has_parameters.then_some(span), "parametric function"),
        ];
        self.reject_clauses(span, clauses)
    }
}
