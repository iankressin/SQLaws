mod at_least_once;
mod at_most_once;
mod finite;
mod foreign_key;
mod no_overlap;
mod not_null;
mod preserves_count;
mod preserves_sum;
mod unique;

use sqlws_ir::{Claim, LawName, Probe, TableName};

use crate::call::{Args, Call, Value};
use crate::example::Example;
use crate::host::TableRef;
use crate::label::label;
use crate::law::{DuckDb, Law, LawDoc, LawError};
use crate::params::{Form, Forms, Params};
use crate::shared::world::World;
use crate::site::Site;

#[derive(Debug, Clone, Copy)]
pub(crate) struct LawDef {
    pub(crate) doc: LawDoc,
    pub(crate) params: Params,
    pub(crate) forms: Forms,
    pub(crate) duckdb: DuckDb,
    pub(crate) probes: fn(&mut Args<'_>, &Site<'_>) -> Result<Vec<Probe>, LawError>,
    pub(crate) holds: fn(&mut Args<'_>, &Site<'_>, &World<'_>) -> Result<bool, LawError>,
    pub(crate) candidates: fn(&Site<'_>) -> Vec<Call>,
    pub(crate) examples: fn() -> Vec<Example>,
}

impl LawDef {
    pub(crate) const fn of<L: Law>(forms: Forms) -> Self {
        Self {
            doc: L::DOC,
            params: L::PARAMS,
            forms,
            duckdb: L::DUCKDB,
            probes: probes_of::<L>,
            holds: holds_of::<L>,
            candidates: L::candidates,
            examples: L::examples,
        }
    }
}

fn probes_of<L: Law>(args: &mut Args<'_>, site: &Site<'_>) -> Result<Vec<Probe>, LawError> {
    L::bind(args, site)?.probes(site)
}

fn holds_of<L: Law>(
    args: &mut Args<'_>,
    site: &Site<'_>,
    world: &World<'_>,
) -> Result<bool, LawError> {
    Ok(L::bind(args, site)?.holds(world)?)
}

pub(crate) const REGISTRY: &[LawDef] = &[
    LawDef::of::<unique::Unique>(Forms::Both),
    LawDef::of::<not_null::NotNull>(Forms::Both),
    LawDef::of::<preserves_sum::PreservesSum>(Forms::Both),
    LawDef::of::<preserves_count::PreservesCount>(Forms::Both),
    LawDef::of::<foreign_key::ForeignKey>(Forms::Axiom),
    LawDef::of::<no_overlap::NoOverlap>(Forms::Both),
    LawDef::of::<at_most_once::AtMostOnce>(Forms::Both),
    LawDef::of::<at_least_once::AtLeastOnce>(Forms::Both),
    LawDef::of::<finite::Finite>(Forms::Both),
];

pub(crate) fn bound<T>(
    def: &LawDef,
    call: &Call,
    site: &Site<'_>,
    run: impl FnOnce(&mut Args<'_>) -> Result<T, LawError>,
) -> Result<T, LawError> {
    let law = || call.law().clone();
    if !def.forms.has(site.form) {
        return Err(LawError::FormNotOpen { law: law(), form: site.form });
    }
    let fields = def.params.fields(site.form);
    if let Some((field, _)) = call.fields().find(|(field, _)| !fields.contains(field)) {
        return Err(LawError::UnknownField { law: law(), field: field.to_owned() });
    }
    let mut args = Args::new(call);
    if site.form == Form::Axiom {
        args.mark_read(def.params.subject.table);
        args.mark_read(def.params.subject.schema);
    }
    let result = run(&mut args)?;
    if let Some(field) = args.first_unread() {
        return Err(LawError::UnreadField { law: law(), field: field.to_owned() });
    }
    Ok(result)
}

#[must_use]
pub fn names() -> Vec<LawName> {
    REGISTRY.iter().map(|def| LawName::new(def.doc.name)).collect()
}

#[doc = "# Errors"]
#[doc = "Returns [`LawError::UnknownLaw`] when no law has that name."]
pub fn doc(law: &LawName) -> Result<LawDoc, LawError> {
    Ok(entry(law)?.doc)
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn params(law: &LawName) -> Result<Params, LawError> {
    Ok(entry(law)?.params)
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn forms(law: &LawName) -> Result<Forms, LawError> {
    Ok(entry(law)?.forms)
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn duckdb(law: &LawName) -> Result<DuckDb, LawError> {
    Ok(entry(law)?.duckdb)
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn examples(law: &LawName) -> Result<Vec<Example>, LawError> {
    Ok((entry(law)?.examples)())
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn candidates(law: &LawName, site: &Site<'_>) -> Result<Vec<Call>, LawError> {
    Ok((entry(law)?.candidates)(site))
}

/// # Errors
/// Returns [`LawError`] when the law is unknown or the call lacks its subject table.
pub fn axiom_subject(call: &Call) -> Result<TableRef, LawError> {
    let subject = entry(call.law())?.params.subject;
    Args::new(call).table(subject.table, subject.schema)
}

/// # Errors
/// Returns [`LawError::UnknownLaw`] when no law has that name.
pub fn as_axiom(call: &Call, table: &TableName) -> Result<Call, LawError> {
    let subject = entry(call.law())?.params.subject;
    Ok(call
        .clone()
        .with(subject.table, Value::Table(table.name().clone()))
        .with(subject.schema, Value::Schema(table.schema().clone())))
}

/// # Errors
/// Returns [`LawError`] when the call does not fit the law's parameters or its site.
pub fn bind(call: &Call, site: &Site<'_>) -> Result<Vec<Claim>, LawError> {
    let def = entry(call.law())?;
    let probes = bound(def, call, site, |args| (def.probes)(args, site))?;
    let label = label(&def.params, call, site)?;
    Ok(vec![Claim { label, probes }])
}

/// # Errors
/// Returns [`LawError`] when the call does not bind or the world lacks what the law reads.
pub fn holds(call: &Call, site: &Site<'_>, world: &World<'_>) -> Result<bool, LawError> {
    let def = entry(call.law())?;
    bound(def, call, site, |args| (def.holds)(args, site, world))
}

fn entry(law: &LawName) -> Result<&'static LawDef, LawError> {
    REGISTRY
        .iter()
        .find(|def| def.doc.name == law.as_str())
        .ok_or_else(|| LawError::UnknownLaw { law: law.clone() })
}

#[must_use]
pub fn readme_table() -> String {
    let mut table = String::from("| Directive | Semantics |\n| :--- | :--- |\n");
    for def in REGISTRY.iter().filter(|def| def.forms.has(Form::Law)) {
        table.push_str(&readme_row(def));
    }
    table
}

fn readme_row(def: &LawDef) -> String {
    format!("| `-- @law {}` | {} |\n", def.params.syntax(def.doc.name), def.doc.meaning)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sqlws_ir::{
        Catalog, CellValue, Claim, ClaimLabel, ColumnName, IrError, JoinKind, LawName, Message,
        Numeric, Piece, Probe, RelationName, Row, SchemaName, SqlType, TableInstance, TableName,
        TypeContext, validate_claim, validate_plan,
    };

    use super::{
        LawDef, as_axiom, axiom_subject, bind, bound, candidates, duckdb, examples, forms, holds,
        names, params,
    };
    use crate::call::{Args, Call, Value};
    use crate::example::Example;
    use crate::host::{Host, HostError, TableRef};
    use crate::law::{DuckDb, FilterRefusal, Law, LawDoc, LawError};
    use crate::params::{Form, Forms, Param, Params, SubjectFields};
    use crate::relation::Relation;
    use crate::shared::logic::always;
    use crate::shared::world::{World, WorldError, sum};
    use crate::site::Site;
    use crate::testing::{PublicHost, public_catalog};

    fn t() -> TableName {
        TableName::public("t")
    }

    fn catalog() -> Catalog {
        public_catalog(&[(
            "t",
            &[("a", SqlType::Int), ("b", SqlType::Text), ("copies", SqlType::Int)],
        )])
    }

    fn call(law: &str, values: Vec<(&str, Value)>) -> Call {
        values
            .into_iter()
            .fold(Call::new(LawName::new(law)), |call, (field, value)| call.with(field, value))
    }

    fn unique(columns: &[&str]) -> Call {
        call("unique", vec![("columns", Value::columns(columns))])
    }

    fn not_null(column: &str) -> Call {
        call("not_null", vec![("column", Value::column(column))])
    }

    fn in_form(call: &Call, form: Form) -> Call {
        match form {
            Form::Law => call.clone(),
            Form::Axiom => as_axiom(call, &t()).unwrap(),
        }
    }

    fn at_t<T>(form: Form, run: impl FnOnce(&Catalog, &Site<'_>) -> T) -> T {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = match form {
            Form::Law => {
                let scan = Relation::from_table(&catalog, &t()).unwrap().into_plan();
                Relation::from_plan(&catalog, scan).unwrap()
            }
            Form::Axiom => host.relation(&TableRef::of(&t())).unwrap(),
        };
        run(&catalog, &Site { subject: &subject, host: &host, form })
    }

    fn bind_at_t(form: Form, call: &Call) -> Result<Vec<Claim>, LawError> {
        at_t(form, |_, site| bind(&in_form(call, form), site))
    }

    fn one_claim(form: Form, call: &Call) -> Claim {
        let claims = bind_at_t(form, call).unwrap();
        assert_eq!(claims.len(), 1, "{call:?}");
        claims.into_iter().next().unwrap()
    }

    fn label_text(form: Form, call: &Call) -> String {
        one_claim(form, call).label.text
    }

    fn with_nulls_distinct(call: Call) -> Call {
        call.with("nulls_distinct", Value::Flag(true))
    }

    #[test]
    fn labels_equal_todays_display() {
        let flag_false = unique(&["a"]).with("nulls_distinct", Value::Flag(false));
        let law_cases = [
            (unique(&["a", "b"]), "unique(a, b)"),
            (with_nulls_distinct(unique(&["a", "b"])), "unique(a, b, nulls_distinct = true)"),
            (flag_false, "unique(a)"),
            (not_null("a"), "not_null(a)"),
        ];
        for (call, expected) in &law_cases {
            assert_eq!(label_text(Form::Law, call), *expected);
        }
        let axiom_cases = [
            (unique(&["a", "b"]), "unique(public.t.a, public.t.b)"),
            (with_nulls_distinct(unique(&["a"])), "unique(public.t.a, nulls_distinct = true)"),
            (not_null("a"), "not_null(public.t.a)"),
        ];
        for (call, expected) in &axiom_cases {
            assert_eq!(label_text(Form::Axiom, call), *expected);
        }
    }

    #[test]
    fn labels_name_the_law_and_the_subject_table_in_axiom_form() {
        let law_label = one_claim(Form::Law, &unique(&["a"])).label;
        let axiom_label = one_claim(Form::Axiom, &unique(&["a"])).label;
        let expected = |text: &str, on| ClaimLabel {
            law: LawName::new("unique"),
            text: text.to_owned(),
            part_of: None,
            on,
        };
        assert_eq!(law_label, expected("unique(a)", None));
        assert_eq!(axiom_label, expected("unique(public.t.a)", Some(t())));
    }

    #[test]
    fn bind_rejects_a_bad_call() {
        let law = |name: &str| LawName::new(name);
        assert_eq!(
            bind_at_t(Form::Law, &call("nope", vec![])),
            Err(LawError::UnknownLaw { law: law("nope") })
        );
        assert_eq!(
            bind_at_t(Form::Law, &not_null("a").with("nulls_distinct", Value::Flag(true))),
            Err(LawError::UnknownField {
                law: law("not_null"),
                field: String::from("nulls_distinct")
            })
        );
        assert_eq!(
            bind_at_t(Form::Law, &not_null("a").with("table", Value::table("t"))),
            Err(LawError::UnknownField { law: law("not_null"), field: String::from("table") })
        );
        assert_eq!(
            bind_at_t(Form::Law, &call("not_null", vec![])),
            Err(LawError::MissingField { law: law("not_null"), field: "column" })
        );
        assert_eq!(
            bind_at_t(Form::Law, &call("not_null", vec![("column", Value::Flag(true))])),
            Err(LawError::WrongKind {
                law: law("not_null"),
                field: "column",
                expected: "a column"
            })
        );
    }

    #[test]
    fn bind_rejects_values_of_another_kind() {
        let law = LawName::new("unique");
        assert_eq!(
            bind_at_t(Form::Law, &call("unique", vec![("columns", Value::column("a"))])),
            Err(LawError::WrongKind {
                law: law.clone(),
                field: "columns",
                expected: "a column list"
            })
        );
        assert_eq!(
            bind_at_t(Form::Law, &unique(&["a"]).with("nulls_distinct", Value::column("a"))),
            Err(LawError::WrongKind { law, field: "nulls_distinct", expected: "true or false" })
        );
    }

    #[derive(Debug, Clone)]
    struct ReadsNothing;

    impl Law for ReadsNothing {
        const DOC: LawDoc = LawDoc { name: "reads_nothing", meaning: "Reads no argument." };
        const PARAMS: Params = Params {
            positional: &[Param::Column("column")],
            options: &[],
            subject: SubjectFields::TABLE,
        };

        fn bind(_: &mut Args<'_>, _: &Site<'_>) -> Result<Self, LawError> {
            Ok(Self)
        }

        fn probes(&self, _: &Site<'_>) -> Result<Vec<Probe>, LawError> {
            Ok(Vec::new())
        }

        fn holds(&self, _: &World<'_>) -> Result<bool, WorldError> {
            Ok(true)
        }

        fn candidates(_: &Site<'_>) -> Vec<Call> {
            Vec::new()
        }

        fn examples() -> Vec<Example> {
            Vec::new()
        }
    }

    #[test]
    fn duckdb_judges_a_law_that_does_not_say_otherwise() {
        assert_eq!(LawDef::of::<ReadsNothing>(Forms::Both).duckdb, DuckDb::Judges);
        assert_eq!(duckdb(&LawName::new("unique")), Ok(DuckDb::Judges));
        assert_eq!(
            duckdb(&LawName::new("nope")),
            Err(LawError::UnknownLaw { law: LawName::new("nope") })
        );
    }

    #[test]
    fn bind_reports_an_unread_field() {
        let def = LawDef::of::<ReadsNothing>(Forms::Both);
        let call = call("reads_nothing", vec![("column", Value::column("a"))]);
        let result =
            at_t(Form::Law, |_, site| bound(&def, &call, site, |args| (def.probes)(args, site)));
        assert_eq!(
            result,
            Err(LawError::UnreadField {
                law: LawName::new("reads_nothing"),
                field: String::from("column"),
            })
        );
    }

    #[test]
    fn bound_checks_the_form_before_the_fields() {
        let def = LawDef::of::<ReadsNothing>(Forms::Axiom);
        let call = call("reads_nothing", vec![("nope", Value::column("a"))]);
        let result =
            at_t(Form::Law, |_, site| bound(&def, &call, site, |args| (def.probes)(args, site)));
        assert_eq!(
            result,
            Err(LawError::FormNotOpen { law: LawName::new("reads_nothing"), form: Form::Law })
        );
    }

    #[test]
    fn unique_keeps_todays_validation_errors() {
        let empty = call("unique", vec![("columns", Value::Columns(Vec::new()))]);
        assert_eq!(bind_at_t(Form::Law, &empty), Err(LawError::Ir(IrError::EmptyUniqueColumns)));
        assert_eq!(
            bind_at_t(Form::Law, &unique(&["a", "zz", "a"])),
            Err(LawError::Ir(IrError::DuplicateColumnName(ColumnName::new("a"))))
        );
        for (form, expected) in [(Form::Law, "zz"), (Form::Axiom, "public.t.zz")] {
            let Err(LawError::Ir(IrError::UnknownColumn(column))) =
                bind_at_t(form, &unique(&["a", "zz"]))
            else {
                panic!("`unique(a, zz)` must name an unknown column in {form} form");
            };
            assert_eq!(column.to_string(), expected);
        }
    }

    #[test]
    fn bind_reports_an_ambiguous_output_column() {
        let catalog = catalog();
        let host = PublicHost { catalog: &catalog };
        let left = Relation::from_table(&catalog, &t()).unwrap();
        let right =
            Relation::from_table(&catalog, &t()).unwrap().rename(&RelationName::new("r")).unwrap();
        let subject = left.join(JoinKind::Inner, right, always()).unwrap();
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        assert!(matches!(
            bind(&not_null("a"), &site),
            Err(LawError::Ir(IrError::AmbiguousColumn(column))) if column.as_str() == "a"
        ));
    }

    fn only_probe(form: Form, call: &Call) -> Probe {
        let claim = one_claim(form, call);
        assert_eq!(claim.probes.len(), 1, "{call:?}");
        claim.probes.into_iter().next().unwrap()
    }

    fn probe_columns(probe: &Probe) -> Vec<String> {
        let output = validate_plan(&catalog(), &probe.rows).unwrap();
        output.columns.iter().map(|column| column.name.to_string()).collect()
    }

    #[test]
    fn unique_on_a_column_named_copies() {
        for form in [Form::Law, Form::Axiom] {
            let probe = only_probe(form, &unique(&["copies"]));
            assert_eq!(probe_columns(&probe), ["copies", "copies_1"]);
            let copies = ColumnName::new("copies");
            let count = ColumnName::new("copies_1");
            let says = Message(vec![
                Piece::Text(String::from("copies = ")),
                Piece::Value(copies),
                Piece::Text(String::from(": ")),
                Piece::Count(count),
                Piece::Text(String::from(" rows")),
            ]);
            assert_eq!(probe.says, says);
        }
    }

    fn text(piece: &str) -> Piece {
        Piece::Text(piece.to_owned())
    }

    #[test]
    fn probes_validate_and_say_what_decisions_fixes() {
        let column = |name: &str| ColumnName::new(name);
        let unique_says = Message(vec![
            text("a = "),
            Piece::Value(column("a")),
            text(", b = "),
            Piece::Value(column("b")),
            text(": "),
            Piece::Count(column("copies")),
            text(" rows"),
        ]);
        for form in [Form::Law, Form::Axiom] {
            let not_null_probe = only_probe(form, &not_null("a"));
            assert_eq!(probe_columns(&not_null_probe), ["a", "b", "copies"]);
            assert_eq!(not_null_probe.says, Message(vec![text("a is NULL")]));
            let unique_probe = only_probe(form, &unique(&["a", "b"]));
            assert_eq!(probe_columns(&unique_probe), ["a", "b", "copies"]);
            assert_eq!(unique_probe.says, unique_says);
            let distinct_probe = only_probe(form, &with_nulls_distinct(unique(&["a", "b"])));
            assert_eq!(probe_columns(&distinct_probe), ["a", "b", "copies"]);
            assert_eq!(distinct_probe.says, unique_says);
        }
    }

    #[test]
    fn axiom_subject_and_as_axiom_round_trip() {
        for table in [t(), TableName::qualified("Billing", "Order Items")] {
            let axiom = as_axiom(&not_null("a"), &table).unwrap();
            assert_eq!(axiom.get("table"), Some(&Value::Table(table.name().clone())));
            assert_eq!(axiom.get("schema"), Some(&Value::Schema(table.schema().clone())));
            assert_eq!(axiom.get("column"), Some(&Value::column("a")));
            assert_eq!(axiom_subject(&axiom), Ok(TableRef::of(&table)));
        }
    }

    #[test]
    fn axiom_subject_reads_an_absent_schema_as_none() {
        let axiom = not_null("a").with("table", Value::table("t"));
        let expected = TableRef { schema: None, name: RelationName::new("t") };
        assert_eq!(axiom_subject(&axiom), Ok(expected));
        assert_eq!(
            axiom_subject(&not_null("a")),
            Err(LawError::MissingField { law: LawName::new("not_null"), field: "table" })
        );
        let schema_only = not_null("a").with("schema", Value::Schema(SchemaName::public()));
        assert_eq!(
            axiom_subject(&schema_only),
            Err(LawError::MissingField { law: LawName::new("not_null"), field: "table" })
        );
        let wrong_schema = axiom.with("schema", Value::column("public"));
        assert_eq!(
            axiom_subject(&wrong_schema),
            Err(LawError::WrongKind {
                law: LawName::new("not_null"),
                field: "schema",
                expected: "a schema",
            })
        );
    }

    fn first_form(law: &LawName, example: &Example) -> Form {
        if example.query.is_some() {
            return Form::Law;
        }
        match forms(law).unwrap() {
            Forms::Law | Forms::Both => Form::Law,
            Forms::Axiom => Form::Axiom,
        }
    }

    fn verdict_from_holds(form: Form, example: &Example) -> Result<bool, LawError> {
        let catalog = example.catalog();
        let host = PublicHost { catalog: &catalog };
        let subject = example.site_subject(&catalog).unwrap();
        let call = match form {
            Form::Law => example.call.clone(),
            Form::Axiom => as_axiom(&example.call, &example.subject).unwrap(),
        };
        let dataset = example.dataset();
        let world = World::new(&dataset[&example.subject], &dataset);
        holds(&call, &Site { subject: &subject, host: &host, form }, &world)
    }

    #[test]
    fn every_axiom_holds_on_an_empty_database() {
        for law in names() {
            let forms = forms(&law).unwrap();
            if !forms.has(Form::Axiom) {
                continue;
            }
            let mut cases = examples(&law).unwrap();
            cases.retain(|example| example.forms(forms).contains(&Form::Axiom));
            assert!(!cases.is_empty(), "missing axiom examples for {law}");
            for mut example in cases {
                example.tables.iter_mut().for_each(|table| table.rows.clear());
                let verdict = verdict_from_holds(Form::Axiom, &example);
                assert_eq!(verdict, Ok(true), "{law}: {}", example.name);
            }
        }
    }

    #[test]
    fn every_example_gets_its_verdict_from_holds() {
        for law in names() {
            let examples = examples(&law).unwrap();
            assert!(!examples.is_empty(), "`{law}` has no example");
            for example in &examples {
                assert_eq!(example.call.law(), &law, "{}", example.name);
                let verdict = verdict_from_holds(first_form(&law, example), example);
                assert_eq!(verdict, Ok(example.holds), "`{law}` example `{}`", example.name);
            }
        }
    }

    #[test]
    fn names_follow_the_registry() {
        let names = names();
        assert_eq!(names[..2], [LawName::new("unique"), LawName::new("not_null")]);
        for law in &names {
            assert_eq!(params(law).unwrap(), super::entry(law).unwrap().params);
        }
        assert_eq!(
            params(&LawName::new("nope")),
            Err(LawError::UnknownLaw { law: LawName::new("nope") })
        );
    }

    fn bind_at(
        catalog: &Catalog,
        subject: &TableName,
        form: Form,
        call: &Call,
    ) -> Result<Vec<Claim>, LawError> {
        let relation = Relation::from_table(catalog, subject)?;
        let host = PublicHost { catalog };
        let site = Site { subject: &relation, host: &host, form };
        match form {
            Form::Law => bind(call, &site),
            Form::Axiom => bind(&as_axiom(call, subject)?, &site),
        }
    }

    fn claim_at(catalog: &Catalog, subject: &TableName, form: Form, call: &Call) -> Claim {
        let claims = bind_at(catalog, subject, form, call).unwrap();
        let [claim] = <[Claim; 1]>::try_from(claims).expect("one claim");
        claim
    }

    fn foreign_key_call(child: &str, parent: &str, column: &str) -> Call {
        Call::new(LawName::new("foreign_key"))
            .with("child_column", Value::column(child))
            .with("parent_table", Value::table(parent))
            .with("parent_column", Value::column(column))
    }

    fn preserves_sum_call(table: &str, input: &str, output: &str) -> Call {
        Call::new(LawName::new("preserves_sum"))
            .with("input_table", Value::table(table))
            .with("input_column", Value::column(input))
            .with("output_column", Value::column(output))
    }

    fn family() -> Catalog {
        public_catalog(&[
            ("child", &[("parent_id", SqlType::Int)]),
            ("parent", &[("id", SqlType::Int)]),
        ])
    }

    fn ledger() -> Catalog {
        public_catalog(&[
            ("orders", &[("amount", SqlType::Int)]),
            ("out", &[("total", SqlType::Numeric)]),
        ])
    }

    fn keyed_ledger() -> Catalog {
        public_catalog(&[
            ("orders", &[("customer_id", SqlType::Int), ("amount", SqlType::Int)]),
            ("out", &[("customer_id", SqlType::Int), ("total", SqlType::Numeric)]),
        ])
    }

    fn renamed(mut catalog: Catalog, from: &TableName, to: &TableName) -> Catalog {
        let schema = catalog.tables.remove(from).expect("the table to rename");
        catalog.tables.insert(to.clone(), schema);
        catalog
    }

    fn one_column(column: &str, cells: Vec<CellValue>) -> TableInstance {
        TableInstance {
            columns: vec![ColumnName::new(column)],
            rows: cells.into_iter().map(|cell| Row { cells: vec![cell] }).collect(),
        }
    }

    fn numeric(text: &str) -> CellValue {
        CellValue::Numeric(Numeric::parse_output(text).expect("a numeric literal"))
    }

    fn output_names(catalog: &Catalog, claim: &Claim) -> Vec<String> {
        assert_eq!(claim.probes.len(), 1);
        let output = validate_plan(catalog, &claim.probes[0].rows).expect("the probe validates");
        output.columns.iter().map(|column| column.name.as_str().to_owned()).collect()
    }

    #[test]
    fn foreign_key_label_equals_todays_display() {
        let child = TableName::public("child");
        let call = foreign_key_call("parent_id", "parent", "id");
        let claim = claim_at(&family(), &child, Form::Axiom, &call);
        assert_eq!(claim.label.text, "foreign_key(public.child.parent_id -> public.parent.id)");
        assert_eq!(claim.label.law, LawName::new("foreign_key"));
        assert_eq!(claim.label.on, Some(child));
        assert_eq!(claim.label.part_of, None);
    }

    #[test]
    fn foreign_key_has_no_law_form_yet() {
        let call = foreign_key_call("parent_id", "parent", "id");
        let bound = bind_at(&family(), &TableName::public("child"), Form::Law, &call);
        assert!(matches!(bound, Err(LawError::FormNotOpen { form: Form::Law, .. })), "{bound:?}");
    }

    #[test]
    fn foreign_key_rejects_mixed_types() {
        let catalog = public_catalog(&[
            ("child", &[("parent_id", SqlType::Int)]),
            ("parent", &[("id", SqlType::Text)]),
        ]);
        let call = foreign_key_call("parent_id", "parent", "id");
        assert_eq!(
            bind_at(&catalog, &TableName::public("child"), Form::Axiom, &call),
            Err(LawError::Ir(IrError::ForeignKeyTypeMismatch {
                child: SqlType::Int,
                parent: SqlType::Text,
            }))
        );
    }

    #[test]
    fn foreign_key_reports_an_unknown_parent() {
        let call = foreign_key_call("parent_id", "nope", "id");
        let bound = bind_at(&family(), &TableName::public("child"), Form::Axiom, &call);
        assert!(matches!(bound, Err(LawError::Host(HostError::UnknownTable(_)))), "{bound:?}");
    }

    #[test]
    fn foreign_key_checks_the_child_column_before_the_parent_table() {
        let call = foreign_key_call("zz", "nope", "id");
        let bound = bind_at(&family(), &TableName::public("child"), Form::Axiom, &call);
        assert!(matches!(bound, Err(LawError::Ir(IrError::UnknownColumn(_)))), "{bound:?}");
    }

    #[test]
    fn probe_validates_for_a_self_reference() {
        let catalog = public_catalog(&[("t", &[("id", SqlType::Int), ("boss_id", SqlType::Int)])]);
        let call = foreign_key_call("boss_id", "t", "id");
        let claim = claim_at(&catalog, &TableName::public("t"), Form::Axiom, &call);
        assert_eq!(output_names(&catalog, &claim), ["key"]);
    }

    #[test]
    fn preserves_sum_label_equals_todays_display() {
        let call = preserves_sum_call("orders", "amount", "total");
        let claim = claim_at(&ledger(), &TableName::public("out"), Form::Law, &call);
        assert_eq!(claim.label.text, "preserves_sum(public.orders.amount -> total)");
        assert_eq!(claim.label.law, LawName::new("preserves_sum"));
        assert_eq!(claim.label.on, None);
        assert_eq!(claim.label.part_of, None);
    }

    #[test]
    fn label_quotes_a_table_as_display_does() {
        let table = TableName::qualified("Billing", "Order Items");
        let catalog = renamed(ledger(), &TableName::public("orders"), &table);
        let call = preserves_sum_call("Order Items", "amount", "total")
            .with("input_schema", Value::schema("Billing"));
        let claim = claim_at(&catalog, &TableName::public("out"), Form::Law, &call);
        assert_eq!(claim.label.text, format!("preserves_sum({table}.amount -> total)"));
    }

    #[test]
    fn preserves_sum_keeps_todays_type_errors() {
        let catalog = public_catalog(&[
            ("orders", &[("amount", SqlType::Int), ("note", SqlType::Text)]),
            ("out", &[("total", SqlType::Numeric), ("label", SqlType::Text)]),
        ]);
        let out = TableName::public("out");
        let mismatch = |context| {
            Err(LawError::Ir(IrError::TypeMismatch {
                expected: SqlType::Int,
                actual: SqlType::Text,
                context,
            }))
        };
        let input = preserves_sum_call("orders", "note", "total");
        let output = preserves_sum_call("orders", "amount", "label");
        let both = preserves_sum_call("orders", "note", "label");
        assert_eq!(
            bind_at(&catalog, &out, Form::Law, &input),
            mismatch(TypeContext::PreservesSumInputColumn)
        );
        assert_eq!(
            bind_at(&catalog, &out, Form::Law, &output),
            mismatch(TypeContext::PreservesSumOutputColumn)
        );
        assert_eq!(
            bind_at(&catalog, &out, Form::Law, &both),
            mismatch(TypeContext::PreservesSumInputColumn)
        );
    }

    #[test]
    fn probe_validates_when_the_query_scans_the_input_table() {
        let catalog = ledger();
        let call = preserves_sum_call("orders", "amount", "amount");
        let claim = claim_at(&catalog, &TableName::public("orders"), Form::Law, &call);
        assert_eq!(output_names(&catalog, &claim), ["input", "output"]);
    }

    #[test]
    fn holds_reads_the_resolved_table() {
        let (public_orders, billing_orders) =
            (TableName::public("orders"), TableName::qualified("billing", "orders"));
        let out = TableName::public("out");
        let mut catalog = ledger();
        let schema = catalog.tables[&public_orders].clone();
        catalog.tables.insert(billing_orders.clone(), schema);
        let dataset = BTreeMap::from([
            (billing_orders, one_column("amount", vec![CellValue::Int(5)])),
            (public_orders, one_column("amount", vec![CellValue::Int(9)])),
            (out.clone(), one_column("total", vec![numeric("5")])),
        ]);
        let subject = Relation::from_table(&catalog, &out).unwrap();
        let host = PublicHost { catalog: &catalog };
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let world = World::new(&dataset[&out], &dataset);
        let call = preserves_sum_call("orders", "amount", "total");
        let billing = call.clone().with("input_schema", Value::schema("billing"));
        assert_eq!(holds(&billing, &site, &world), Ok(true));
        assert_eq!(holds(&call, &site, &world), Ok(false));
    }

    #[test]
    fn sum_rejects_a_non_finite_cell() {
        let rows = one_column("a", vec![CellValue::Int(1), CellValue::Numeric(Numeric::NaN)]);
        let summed = sum(&rows, &ColumnName::new("a"));
        assert!(matches!(summed, Err(WorldError::NonFinite { .. })), "{summed:?}");
    }

    #[test]
    fn sum_is_exact_and_reads_no_rows_as_zero() {
        let a = ColumnName::new("a");
        let total = |cells| sum(&one_column("a", cells), &a).unwrap();
        let equal = |left, right| total(left).compare(total(right)).unwrap();
        assert!(equal(vec![CellValue::Int(3)], vec![numeric("1.5"), numeric("1.5")]).is_eq());
        assert!(equal(vec![numeric("0.1"), numeric("0.2")], vec![numeric("0.30")]).is_eq());
        assert!(equal(vec![], vec![CellValue::Null, CellValue::Null]).is_eq());
        assert!(equal(vec![CellValue::Int(0)], vec![]).is_eq());
        assert!(equal(vec![numeric("-0.5")], vec![]).is_lt());
        assert!(equal(vec![numeric("2.01")], vec![CellValue::Int(2)]).is_gt());
    }

    #[test]
    fn sum_reports_overflow_and_cells_it_cannot_add() {
        let a = ColumnName::new("a");
        let overflow = one_column("a", vec![CellValue::Int(i128::MAX), CellValue::Int(1)]);
        assert_eq!(sum(&overflow, &a).err(), Some(WorldError::Overflow));
        let text = CellValue::Text(String::from("x"));
        assert_eq!(
            sum(&one_column("a", vec![text.clone()]), &a).err(),
            Some(WorldError::NotSummable { column: a.clone(), value: text })
        );
        assert_eq!(
            sum(&one_column("a", vec![]), &ColumnName::new("b")).err(),
            Some(WorldError::MissingColumn(ColumnName::new("b")))
        );
    }

    #[test]
    fn probes_say_what_decisions_fixes_for_foreign_key_and_preserves_sum() {
        let call = foreign_key_call("parent_id", "parent", "id");
        let child = TableName::public("child");
        let claim = claim_at(&family(), &child, Form::Axiom, &call);
        assert_eq!(
            claim.probes[0].says,
            Message(vec![
                text("parent_id = "),
                Piece::Value(ColumnName::new("key")),
                text(" has no row in public.parent.id"),
            ])
        );
        let call = preserves_sum_call("orders", "amount", "total");
        let out = TableName::public("out");
        let claim = claim_at(&ledger(), &out, Form::Law, &call);
        assert_eq!(
            claim.probes[0].says,
            Message(vec![
                text("SUM(total) = "),
                Piece::Count(ColumnName::new("output")),
                text(", SUM(public.orders.amount) = "),
                Piece::Count(ColumnName::new("input")),
            ])
        );
    }

    #[test]
    fn names_list_the_laws_in_registry_order() {
        let expected = [
            "unique",
            "not_null",
            "preserves_sum",
            "preserves_count",
            "foreign_key",
            "no_overlap",
            "at_most_once",
            "at_least_once",
            "finite",
        ]
        .map(LawName::new);
        assert_eq!(names(), expected);
        assert_eq!(forms(&LawName::new("no_overlap")), Ok(Forms::Both));
        assert_eq!(forms(&LawName::new("preserves_sum")), Ok(Forms::Both));
        assert_eq!(forms(&LawName::new("preserves_count")), Ok(Forms::Both));
        assert_eq!(forms(&LawName::new("foreign_key")), Ok(Forms::Axiom));
        assert_eq!(forms(&LawName::new("at_most_once")), Ok(Forms::Both));
        assert_eq!(forms(&LawName::new("at_least_once")), Ok(Forms::Both));
    }

    fn counting() -> Call {
        Call::new(LawName::new("preserves_count")).with("input_table", Value::table("transactions"))
    }

    fn chain() -> Catalog {
        public_catalog(&[
            ("transactions", &[("status", SqlType::Int)]),
            ("blocks", &[("tx_count", SqlType::Int), ("label", SqlType::Text)]),
        ])
    }

    fn blocks() -> TableName {
        TableName::public("blocks")
    }

    #[test]
    fn preserves_count_labels() {
        let summing = counting().with("output_column", Value::column("tx_count"));
        let filtered = counting().with("filtered", Value::Flag(true));
        let law_cases = [
            (&counting(), "preserves_count(public.transactions)"),
            (&summing, "preserves_count(public.transactions -> tx_count)"),
            (&filtered, "preserves_count(public.transactions, filtered = true)"),
        ];
        for (call, expected) in law_cases {
            let label = claim_at(&chain(), &blocks(), Form::Law, call).label;
            assert_eq!(label.text, expected);
            assert_eq!(label.on, None);
        }
        let axiom_cases = [
            (&counting(), "preserves_count(public.transactions)"),
            (&summing, "preserves_count(public.transactions -> public.blocks.tx_count)"),
        ];
        for (call, expected) in axiom_cases {
            let label = claim_at(&chain(), &blocks(), Form::Axiom, call).label;
            assert_eq!(label.text, expected);
            assert_eq!(label.law, LawName::new("preserves_count"));
            assert_eq!(label.on, Some(blocks()));
        }
        let refused = bind_at(&chain(), &blocks(), Form::Axiom, &filtered);
        assert!(matches!(refused, Err(LawError::FilteredRefused { .. })), "{refused:?}");
    }

    #[test]
    fn preserves_count_rejects_a_text_output_column() {
        let call = counting().with("output_column", Value::column("label"));
        for form in [Form::Law, Form::Axiom] {
            assert_eq!(
                bind_at(&chain(), &blocks(), form, &call),
                Err(LawError::NotSummable {
                    law: LawName::new("preserves_count"),
                    column: ColumnName::new("label"),
                    actual: SqlType::Text,
                })
            );
        }
    }

    #[test]
    fn preserves_count_refuses_filtered_in_an_axiom() {
        let call = counting().with("filtered", Value::Flag(true));
        assert_eq!(
            bind_at(&chain(), &blocks(), Form::Axiom, &call),
            Err(LawError::FilteredRefused {
                law: LawName::new("preserves_count"),
                reason: FilterRefusal::InAxiom,
            })
        );
    }

    #[test]
    fn preserves_sum_filtered_labels() {
        let filtered =
            preserves_sum_call("orders", "amount", "total").with("filtered", Value::Flag(true));
        let keyed = filtered.clone().with("by", Value::pairs(&[("customer_id", "customer_id")]));
        let cases = [
            (&filtered, "preserves_sum(public.orders.amount -> total, filtered = true)"),
            (
                &keyed,
                "preserves_sum(public.orders.amount -> total, by = customer_id, filtered = true)",
            ),
        ];
        for (call, expected) in cases {
            let label = claim_at(&keyed_ledger(), &TableName::public("out"), Form::Law, call).label;
            assert_eq!(label.text, expected);
            assert_eq!(label.law, LawName::new("preserves_sum"));
            assert_eq!(label.on, None);
        }
    }

    #[test]
    fn preserves_sum_refuses_filtered_in_an_axiom() {
        let call =
            preserves_sum_call("orders", "amount", "total").with("filtered", Value::Flag(true));
        assert_eq!(
            bind_at(&ledger(), &TableName::public("out"), Form::Axiom, &call),
            Err(LawError::FilteredRefused {
                law: LawName::new("preserves_sum"),
                reason: FilterRefusal::InAxiom,
            })
        );
    }

    #[test]
    fn preserves_sum_has_an_axiom_form() {
        let call = preserves_sum_call("orders", "amount", "total");
        let out = TableName::public("out");
        let axiom = claim_at(&ledger(), &out, Form::Axiom, &call);
        let law = claim_at(&ledger(), &out, Form::Law, &call);
        assert_eq!(axiom.label.text, "preserves_sum(public.orders.amount -> public.out.total)");
        assert_eq!(axiom.label.law, LawName::new("preserves_sum"));
        assert_eq!(axiom.label.on, Some(out));
        assert_eq!(axiom.probes, law.probes);
    }

    #[test]
    fn table_fields_report_a_missing_or_wrong_value() {
        let out = TableName::public("out");
        let law = LawName::new("preserves_sum");
        let no_table = Call::new(law.clone())
            .with("input_column", Value::column("amount"))
            .with("output_column", Value::column("total"));
        let column_as_table = no_table.clone().with("input_table", Value::column("orders"));
        let table_as_schema = preserves_sum_call("orders", "amount", "total")
            .with("input_schema", Value::table("public"));
        assert_eq!(
            bind_at(&ledger(), &out, Form::Law, &no_table),
            Err(LawError::MissingField { law: law.clone(), field: "input_table" })
        );
        assert_eq!(
            bind_at(&ledger(), &out, Form::Law, &column_as_table),
            Err(LawError::WrongKind {
                law: law.clone(),
                field: "input_table",
                expected: "a table"
            })
        );
        assert_eq!(
            bind_at(&ledger(), &out, Form::Law, &table_as_schema),
            Err(LawError::WrongKind { law, field: "input_schema", expected: "a schema" })
        );
    }

    #[test]
    fn foreign_key_and_preserves_sum_examples_are_the_planned_ones() {
        let names = |law| -> Vec<&str> {
            examples(&LawName::new(law)).unwrap().iter().map(|example| example.name).collect()
        };
        assert_eq!(
            names("foreign_key"),
            [
                "empty_child",
                "empty_parent",
                "null_child_key",
                "null_parent_key",
                "duplicate_children",
                "duplicate_parents",
                "missing_parent",
            ]
        );
        assert_eq!(
            names("preserves_sum"),
            [
                "both_empty",
                "empty_output_zero_input",
                "empty_output",
                "null_cells_are_skipped",
                "all_null_reads_as_zero",
                "duplicate_rows",
                "lost_row",
                "int_against_numeric",
                "filtered_skips_null_and_false",
                "filtered_keeps_duplicates",
                "filtered_skips_null_amounts",
                "filtered_empty_table",
                "where_without_filtered",
                "filtered_on_the_summed_column",
                "by_both_empty",
                "by_matching_keys",
                "by_null_key_matches",
                "by_null_key_only_in_input",
                "by_null_key_only_in_output",
                "by_lost_key",
                "by_extra_key",
                "by_extra_zero_key",
                "by_two_keys_match",
                "by_two_keys_mismatch",
                "by_int_and_numeric_keys_match",
                "by_int_and_numeric_keys_differ",
                "by_filtered_skips_null_and_false",
                "by_filtered_empty",
            ]
        );
    }

    #[test]
    fn candidates_pair_columns_by_type() {
        let catalog = public_catalog(&[
            ("child", &[("id", SqlType::Int), ("note", SqlType::Text)]),
            ("parent", &[("id", SqlType::Int), ("label", SqlType::Text)]),
        ]);
        let subject = Relation::from_table(&catalog, &TableName::public("child")).unwrap();
        let host = PublicHost { catalog: &catalog };
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let parent = |child: &str, column: &str| {
            Call::new(LawName::new("foreign_key"))
                .with("child_column", Value::column(child))
                .with("parent_table", Value::table("parent"))
                .with("parent_schema", Value::schema("public"))
                .with("parent_column", Value::column(column))
        };
        assert_eq!(
            candidates(&LawName::new("foreign_key"), &site),
            Ok(vec![parent("id", "id"), parent("note", "label")])
        );
        let input = |table: &str| {
            preserves_sum_call(table, "id", "id").with("input_schema", Value::schema("public"))
        };
        let keyed =
            |table: &str, keys: &[(&str, &str)]| input(table).with("by", Value::pairs(keys));
        assert_eq!(
            candidates(&LawName::new("preserves_sum"), &site),
            Ok(vec![
                input("child"),
                input("parent"),
                keyed("child", &[("id", "id")]),
                keyed("child", &[("id", "id"), ("note", "note")]),
                keyed("parent", &[("id", "id")]),
                keyed("parent", &[("id", "id"), ("label", "note")]),
            ])
        );
    }

    fn keyed_chain() -> Catalog {
        public_catalog(&[
            (
                "transactions",
                &[
                    ("block_hash", SqlType::Text),
                    ("token", SqlType::Text),
                    ("status", SqlType::Int),
                ],
            ),
            (
                "blocks",
                &[
                    ("hash", SqlType::Text),
                    ("token", SqlType::Text),
                    ("tx_count", SqlType::Int),
                    ("number", SqlType::Int),
                    ("total", SqlType::Int),
                    ("x", SqlType::Int),
                    ("b", SqlType::Text),
                ],
            ),
            ("orders", &[("amount", SqlType::Int), ("a", SqlType::Int), ("b", SqlType::Text)]),
        ])
    }

    fn by_block_hash(output: &str) -> Call {
        counting()
            .with("output_column", Value::column("tx_count"))
            .with("by", Value::pairs(&[("block_hash", output)]))
    }

    #[test]
    fn by_labels_and_errors() {
        let summing = by_block_hash("hash");
        let filtered = counting()
            .with("by", Value::pairs(&[("token", "token")]))
            .with("filtered", Value::Flag(true));
        let sum = preserves_sum_call("orders", "amount", "total")
            .with("by", Value::pairs(&[("a", "x"), ("b", "b")]));
        let law_cases = [
            (
                &summing,
                "preserves_count(public.transactions -> tx_count, by = (block_hash -> hash))",
            ),
            (&filtered, "preserves_count(public.transactions, by = token, filtered = true)"),
            (&sum, "preserves_sum(public.orders.amount -> total, by = (a -> x, b))"),
        ];
        for (call, expected) in law_cases {
            assert_eq!(claim_at(&keyed_chain(), &blocks(), Form::Law, call).label.text, expected);
        }
        let axiom_cases = [
            (
                &summing,
                "preserves_count(public.transactions -> public.blocks.tx_count, by = (block_hash -> hash))",
            ),
            (&sum, "preserves_sum(public.orders.amount -> public.blocks.total, by = (a -> x, b))"),
        ];
        for (call, expected) in axiom_cases {
            let label = claim_at(&keyed_chain(), &blocks(), Form::Axiom, call).label;
            assert_eq!(label.text, expected);
            assert_eq!(label.on, Some(blocks()));
        }
        let refused = bind_at(&keyed_chain(), &blocks(), Form::Axiom, &filtered);
        assert!(matches!(refused, Err(LawError::FilteredRefused { .. })), "{refused:?}");
    }

    fn bounded(law: &str) -> Call {
        Call::new(LawName::new(law)).with("input_table", Value::table("transactions"))
    }

    fn assert_bounded_labels(law: &str) {
        let plain = bounded(law);
        let summing = plain.clone().with("output_column", Value::column("tx_count"));
        let keyed = summing.clone().with("by", Value::pairs(&[("block_hash", "hash")]));
        let filtered = plain
            .clone()
            .with("by", Value::pairs(&[("token", "token")]))
            .with("filtered", Value::Flag(true));
        let law_cases = [
            (&plain, format!("{law}(public.transactions)")),
            (&summing, format!("{law}(public.transactions -> tx_count)")),
            (&keyed, format!("{law}(public.transactions -> tx_count, by = (block_hash -> hash))")),
            (&filtered, format!("{law}(public.transactions, by = token, filtered = true)")),
        ];
        for (call, expected) in law_cases {
            let label = claim_at(&keyed_chain(), &blocks(), Form::Law, call).label;
            assert_eq!((label.text, label.on), (expected, None));
        }
        let axiom_cases = [
            (&plain, format!("{law}(public.transactions)")),
            (
                &keyed,
                format!(
                    "{law}(public.transactions -> public.blocks.tx_count, by = (block_hash -> hash))"
                ),
            ),
        ];
        for (call, expected) in axiom_cases {
            let label = claim_at(&keyed_chain(), &blocks(), Form::Axiom, call).label;
            assert_eq!(label.law, LawName::new(law));
            assert_eq!((label.text, label.on), (expected, Some(blocks())));
        }
    }

    fn assert_bounded_errors(law: &str) {
        let name = LawName::new(law);
        let text_output = bounded(law).with("output_column", Value::column("token"));
        for form in [Form::Law, Form::Axiom] {
            assert_eq!(
                bind_at(&keyed_chain(), &blocks(), form, &text_output),
                Err(LawError::NotSummable {
                    law: name.clone(),
                    column: ColumnName::new("token"),
                    actual: SqlType::Text,
                })
            );
        }
        let filtered = bounded(law).with("filtered", Value::Flag(true));
        assert_eq!(
            bind_at(&keyed_chain(), &blocks(), Form::Axiom, &filtered),
            Err(LawError::FilteredRefused { law: name.clone(), reason: FilterRefusal::InAxiom })
        );
        let mismatched = bounded(law).with("by", Value::pairs(&[("block_hash", "number")]));
        assert_eq!(
            bind_at(&keyed_chain(), &blocks(), Form::Law, &mismatched),
            Err(LawError::KeyTypeMismatch {
                law: name,
                input: ColumnName::new("block_hash"),
                input_type: SqlType::Text,
                output: ColumnName::new("number"),
                output_type: SqlType::Int,
            })
        );
    }

    #[test]
    fn at_most_once_and_at_least_once_labels_and_errors() {
        for law in ["at_most_once", "at_least_once"] {
            assert_bounded_labels(law);
            assert_bounded_errors(law);
        }
    }

    #[test]
    fn by_reports_key_errors() {
        let mismatch = bind_at(&keyed_chain(), &blocks(), Form::Law, &by_block_hash("number"));
        let Err(err) = mismatch else { panic!("expected KeyTypeMismatch, got {mismatch:?}") };
        assert_eq!(
            err.to_string(),
            "`preserves_count`: key `block_hash` is TEXT, but `number` is INT"
        );
        assert_eq!(
            err,
            LawError::KeyTypeMismatch {
                law: LawName::new("preserves_count"),
                input: ColumnName::new("block_hash"),
                input_type: SqlType::Text,
                output: ColumnName::new("number"),
                output_type: SqlType::Int,
            }
        );
        let duplicate = |pairs: &[(&str, &str)]| {
            let call = counting().with("by", Value::pairs(pairs));
            bind_at(&keyed_chain(), &blocks(), Form::Law, &call)
        };
        let column =
            |name: &str| Err(LawError::Ir(IrError::DuplicateColumnName(ColumnName::new(name))));
        assert_eq!(
            duplicate(&[("block_hash", "hash"), ("block_hash", "token")]),
            column("block_hash")
        );
        assert_eq!(duplicate(&[("block_hash", "hash"), ("token", "hash")]), column("hash"));
        assert!(duplicate(&[("block_hash", "token"), ("token", "hash")]).is_ok());
    }

    #[test]
    fn keyed_claim_has_two_probes_with_keyed_sentences() {
        let claim = claim_at(&keyed_chain(), &blocks(), Form::Law, &by_block_hash("hash"));
        let says = Message(vec![
            text("key hash = "),
            Piece::Value(ColumnName::new("k0")),
            text(": SUM(tx_count) = "),
            Piece::Count(ColumnName::new("output")),
            text(", COUNT(*) FROM public.transactions = "),
            Piece::Count(ColumnName::new("input")),
        ]);
        assert_eq!(claim.probes.len(), 2);
        for probe in &claim.probes {
            assert_eq!(probe.says, says);
            assert!(validate_plan(&keyed_chain(), &probe.rows).is_ok(), "{probe:?}");
        }
        let two_keys =
            counting().with("by", Value::pairs(&[("token", "token"), ("block_hash", "hash")]));
        let claim = claim_at(&keyed_chain(), &blocks(), Form::Law, &two_keys);
        let says = Message(vec![
            text("key token = "),
            Piece::Value(ColumnName::new("k0")),
            text(", hash = "),
            Piece::Value(ColumnName::new("k1")),
            text(": COUNT(*) = "),
            Piece::Count(ColumnName::new("output")),
            text(", COUNT(*) FROM public.transactions = "),
            Piece::Count(ColumnName::new("input")),
        ]);
        assert_eq!(claim.probes.len(), 2);
        assert!(claim.probes.iter().all(|probe| probe.says == says), "{:?}", claim.probes);
    }

    fn candles() -> Catalog {
        public_catalog(&[(
            "candles",
            &[
                ("token", SqlType::Text),
                ("interval", SqlType::Int),
                ("open_time", SqlType::Int),
                ("close_time", SqlType::Numeric),
                ("open_date", SqlType::Date),
                ("close_at", SqlType::Timestamp),
                ("live", SqlType::Bool),
                ("blob", SqlType::Opaque),
            ],
        )])
    }

    fn no_overlap(start: &str, end: &str, by: Option<&[&str]>) -> Call {
        let call = Call::new(LawName::new("no_overlap"))
            .with("start", Value::column(start))
            .with("end", Value::column(end));
        match by {
            Some(by) => call.with("by", Value::columns(by)),
            None => call,
        }
    }

    fn candles_claim(catalog: &Catalog, form: Form, call: &Call) -> Claim {
        let subject = TableName::public("candles");
        let claim = claim_at(catalog, &subject, form, call);
        assert_eq!(validate_claim(catalog, &claim), Ok(()), "{call:?}");
        claim
    }

    fn overlap_message(keys: &[(&str, &str)], range: &str, bounds: [&str; 4]) -> Message {
        let mut pieces = Vec::new();
        for (position, (key, slot)) in keys.iter().enumerate() {
            let lead = if position == 0 { "key " } else { ", " };
            pieces.push(text(&format!("{lead}{key} = ")));
            pieces.push(Piece::Value(ColumnName::new(*slot)));
        }
        let lead = if keys.is_empty() { "" } else { ": " };
        let [a_start, a_end, b_start, b_end] =
            bounds.map(|slot| Piece::Value(ColumnName::new(slot)));
        pieces.extend([
            text(&format!("{lead}[{range}): [")),
            a_start,
            text(", "),
            a_end,
            text(") overlaps ["),
            b_start,
            text(", "),
            b_end,
            text(")"),
        ]);
        Message(pieces)
    }

    #[test]
    fn no_overlap_labels_sentences_candidates_and_errors() {
        assert_no_overlap_labels();
        assert_no_overlap_sentences();
        assert_no_overlap_candidates();
        assert_no_overlap_errors();
    }

    fn assert_no_overlap_labels() {
        let catalog = candles();
        let unkeyed = no_overlap("open_time", "close_time", None);
        let one_key = no_overlap("open_time", "close_time", Some(&["token"]));
        let two_keys = no_overlap("open_time", "close_time", Some(&["token", "interval"]));
        let no_keys = no_overlap("open_time", "close_time", Some(&[]));
        let law_cases = [
            (&unkeyed, "no_overlap(open_time, close_time)"),
            (&one_key, "no_overlap(open_time, close_time, by = token)"),
            (&two_keys, "no_overlap(open_time, close_time, by = (token, interval))"),
        ];
        for (call, expected) in law_cases {
            let label = candles_claim(&catalog, Form::Law, call).label;
            assert_eq!((label.text.as_str(), label.on), (expected, None));
        }
        let public = Some(TableName::public("candles"));
        let axiom_cases = [
            (&unkeyed, "no_overlap(public.candles.open_time, public.candles.close_time)"),
            (&no_keys, "no_overlap(public.candles.open_time, public.candles.close_time)"),
            (
                &one_key,
                "no_overlap(public.candles.open_time, public.candles.close_time, by = token)",
            ),
        ];
        for (call, expected) in axiom_cases {
            let label = candles_claim(&catalog, Form::Axiom, call).label;
            assert_eq!((label.text.as_str(), label.on), (expected, public.clone()));
        }
        let analytics = TableName::qualified("analytics", "candles");
        let analytics_catalog = renamed(candles(), &TableName::public("candles"), &analytics);
        let label = claim_at(&analytics_catalog, &analytics, Form::Axiom, &two_keys).label;
        assert_eq!(
            label.text,
            "no_overlap(analytics.candles.open_time, analytics.candles.close_time, \
             by = (token, interval))"
        );
        assert_eq!(label.on, Some(analytics));
    }

    fn assert_no_overlap_sentences() {
        let catalog = candles();
        let slots = ["a0", "a1", "b0", "b1"];
        let cases = [
            (
                no_overlap("open_time", "close_time", None),
                overlap_message(&[], "open_time, close_time", slots),
            ),
            (
                no_overlap("open_time", "close_time", Some(&["token", "interval"])),
                overlap_message(
                    &[("token", "a2"), ("interval", "a3")],
                    "open_time, close_time",
                    slots,
                ),
            ),
            (
                no_overlap("open_time", "open_time", None),
                overlap_message(&[], "open_time, open_time", ["a0", "a0", "b0", "b0"]),
            ),
            (
                no_overlap("open_time", "close_time", Some(&["open_time"])),
                overlap_message(&[("open_time", "a0")], "open_time, close_time", slots),
            ),
        ];
        for (call, says) in cases {
            let claim = candles_claim(&catalog, Form::Law, &call);
            assert_eq!(claim.probes.len(), 2, "{call:?}");
            assert!(claim.probes.iter().all(|probe| probe.says == says), "{:?}", claim.probes);
        }
    }

    fn assert_no_overlap_candidates() {
        let catalog = candles();
        let relation = Relation::from_table(&catalog, &TableName::public("candles")).unwrap();
        let host = PublicHost { catalog: &catalog };
        let site = Site { subject: &relation, host: &host, form: Form::Law };
        let offered = candidates(&LawName::new("no_overlap"), &site).unwrap();
        assert_eq!(
            offered[..3],
            [
                no_overlap("interval", "open_time", None),
                no_overlap("interval", "open_time", Some(&["token"])),
                no_overlap("interval", "open_time", Some(&["token", "close_time"])),
            ]
        );
        assert_eq!(offered.len(), 9);
        for call in &offered {
            assert!(bind(call, &site).is_ok(), "{call:?}");
        }
    }

    fn assert_no_overlap_errors() {
        let catalog = candles();
        let subject = TableName::public("candles");
        let bind_call = |call: &Call| bind_at(&catalog, &subject, Form::Law, call);
        let law = || LawName::new("no_overlap");
        for (column, actual) in
            [("token", SqlType::Text), ("live", SqlType::Bool), ("blob", SqlType::Opaque)]
        {
            let expected =
                Err(LawError::NotOrderable { law: law(), column: ColumnName::new(column), actual });
            assert_eq!(bind_call(&no_overlap(column, "open_time", None)), expected);
            assert_eq!(bind_call(&no_overlap("open_time", column, None)), expected);
        }
        assert_eq!(
            bind_call(&no_overlap("open_date", "close_at", None)),
            Err(LawError::BoundTypeMismatch {
                law: law(),
                start: ColumnName::new("open_date"),
                start_type: SqlType::Date,
                end: ColumnName::new("close_at"),
                end_type: SqlType::Timestamp,
            })
        );
        assert_eq!(
            bind_call(&no_overlap("open_time", "close_time", Some(&["token", "token"]))),
            Err(LawError::Ir(IrError::DuplicateColumnName(ColumnName::new("token"))))
        );
        assert!(bind_call(&no_overlap("open_time", "close_time", Some(&["blob", "live"]))).is_ok());
        for call in [
            no_overlap("open_time", "nope", None),
            no_overlap("open_time", "close_time", Some(&["nope"])),
        ] {
            let error = bind_call(&call);
            assert!(matches!(error, Err(LawError::Ir(IrError::UnknownColumn(_)))), "{error:?}");
        }
    }

    fn finite(column: &str) -> Call {
        Call::new(LawName::new("finite")).with("column", Value::column(column))
    }

    fn readings() -> Catalog {
        public_catalog(&[(
            "readings",
            &[
                ("x", SqlType::Numeric),
                ("units", SqlType::Int),
                ("ok", SqlType::Bool),
                ("note", SqlType::Text),
                ("day", SqlType::Date),
                ("at", SqlType::Timestamp),
                ("at_tz", SqlType::TimestampTz),
                ("raw", SqlType::Opaque),
                ("y", SqlType::Numeric),
            ],
        )])
    }

    #[test]
    fn finite_prints_its_column_and_the_value_that_breaks_it() {
        let table = TableName::public("readings");
        let says =
            Message(vec![Piece::Text(String::from("x is ")), Piece::Value(ColumnName::new("x"))]);
        for (form, text) in [(Form::Law, "finite(x)"), (Form::Axiom, "finite(public.readings.x)")] {
            let claim = claim_at(&readings(), &table, form, &finite("x"));
            assert_eq!(claim.label.text, text);
            assert_eq!(claim.probes.len(), 1);
            assert_eq!(claim.probes[0].says, says);
        }
    }

    #[test]
    fn finite_takes_only_a_numeric_column() {
        let table = TableName::public("readings");
        let others = [
            ("units", SqlType::Int),
            ("ok", SqlType::Bool),
            ("note", SqlType::Text),
            ("day", SqlType::Date),
            ("at", SqlType::Timestamp),
            ("at_tz", SqlType::TimestampTz),
            ("raw", SqlType::Opaque),
        ];
        for form in [Form::Law, Form::Axiom] {
            for (column, actual) in others {
                assert_eq!(
                    bind_at(&readings(), &table, form, &finite(column)),
                    Err(LawError::NotNumeric {
                        law: LawName::new("finite"),
                        column: ColumnName::new(column),
                        actual,
                    })
                );
            }
        }
    }

    #[test]
    fn finite_offers_each_numeric_column() {
        let catalog = readings();
        let subject = Relation::from_table(&catalog, &TableName::public("readings")).unwrap();
        let host = PublicHost { catalog: &catalog };
        let site = Site { subject: &subject, host: &host, form: Form::Law };
        let offered = candidates(&LawName::new("finite"), &site).unwrap();
        assert_eq!(offered, [finite("x"), finite("y")]);
    }
}
