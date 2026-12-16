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
use crate::counts::Count;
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
    LawDef::of::<Count<preserves_count::PreservesCount>>(Forms::Both),
    LawDef::of::<foreign_key::ForeignKey>(Forms::Axiom),
    LawDef::of::<no_overlap::NoOverlap>(Forms::Both),
    LawDef::of::<Count<at_most_once::AtMostOnce>>(Forms::Both),
    LawDef::of::<Count<at_least_once::AtLeastOnce>>(Forms::Both),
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

macro_rules! registry_getter {
    ($getter:ident -> $value:ty, $read:expr) => {
        /// # Errors
        /// Returns [`LawError::UnknownLaw`] when no law has that name.
        pub fn $getter(law: &LawName) -> Result<$value, LawError> {
            entry(law).map($read)
        }
    };
}

registry_getter!(doc -> LawDoc, |def| def.doc);
registry_getter!(params -> Params, |def| def.params);
registry_getter!(forms -> Forms, |def| def.forms);
registry_getter!(duckdb -> DuckDb, |def| def.duckdb);
registry_getter!(examples -> Vec<Example>, |def| (def.examples)());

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
        CellValue, ClaimLabel, ColumnName, ColumnRef, IrError, JoinKind, Numeric, RelationName,
        Row, SchemaName, SqlType, TableInstance, TypeContext, validate_claim, validate_plan,
    };

    use super::*;
    use crate::host::HostError;
    use crate::law::FilterRefusal;
    use crate::params::{Param, SubjectFields};
    use crate::relation::Relation;
    use crate::shared::logic::always;
    use crate::shared::world::WorldError;
    use crate::testing::{Fixture, LawSubject, PublicHost, fixture, says};

    const LAW: Form = Form::Law;
    const AXIOM: Form = Form::Axiom;

    impl Fixture {
        fn bind(&self, form: Form, call: &Call) -> Result<Vec<Claim>, LawError> {
            let call = match form {
                Form::Law => call.clone(),
                Form::Axiom => as_axiom(call, &self.subject).unwrap(),
            };
            self.site(form, |site| bind(&call, site))
        }

        fn claim(&self, form: Form, call: &Call) -> Claim {
            let claims = self.bind(form, call).unwrap();
            let [claim] = <[Claim; 1]>::try_from(claims).expect("one claim");
            assert_eq!(validate_claim(&self.catalog, &claim), Ok(()), "{call:?}");
            claim
        }

        fn probe(&self, form: Form, call: &Call) -> Probe {
            let [probe] = <[Probe; 1]>::try_from(self.claim(form, call).probes).expect("one probe");
            probe
        }

        fn output_columns(&self, probe: &Probe) -> Vec<String> {
            let output = validate_plan(&self.catalog, &probe.rows).unwrap();
            output.columns.iter().map(|column| column.name.to_string()).collect()
        }

        fn assert_labels<S: AsRef<str>>(&self, cases: &[(Form, &Call, S)]) {
            for (form, call, text) in cases {
                let on = match form {
                    Form::Law => None,
                    Form::Axiom => Some(self.subject.clone()),
                };
                let text = text.as_ref().to_owned();
                let expected = ClaimLabel { law: call.law().clone(), text, part_of: None, on };
                assert_eq!(self.claim(*form, call).label, expected);
            }
        }

        fn assert_refuses(&self, cases: Vec<(Form, Call, LawError)>) {
            for (form, call, error) in cases {
                assert_eq!(self.bind(form, &call), Err(error), "{form}: {call:?}");
            }
        }

        fn assert_pairs_say(&self, cases: &[(Call, String)]) {
            for (call, sentence) in cases {
                let claim = self.claim(LAW, call);
                let expected = says(sentence);
                assert_eq!(claim.probes.len(), 2, "{call:?}");
                assert!(claim.probes.iter().all(|probe| probe.says == expected), "{claim:?}");
            }
        }

        fn candidates(&self, law_name: &str) -> Vec<Call> {
            self.site(LAW, |site| candidates(&law(law_name), site)).unwrap()
        }
    }

    fn law(name: &str) -> LawName {
        LawName::new(name)
    }

    fn column(name: &str) -> ColumnName {
        ColumnName::new(name)
    }

    fn missing(law_name: &str, field: &'static str) -> LawError {
        LawError::MissingField { law: law(law_name), field }
    }

    fn wrong_kind(law_name: &str, field: &'static str, expected: &'static str) -> LawError {
        LawError::WrongKind { law: law(law_name), field, expected }
    }

    fn in_axiom(law_name: &str) -> LawError {
        LawError::FilteredRefused { law: law(law_name), reason: FilterRefusal::InAxiom }
    }

    fn unknown_column(table: &str, name: &str) -> LawError {
        let qualifier = TableName::public(table).qualifier();
        LawError::Ir(IrError::UnknownColumn(ColumnRef::qualified(qualifier, column(name))))
    }

    fn duplicate(name: &str) -> LawError {
        LawError::Ir(IrError::DuplicateColumnName(column(name)))
    }

    fn call(law_name: &str, values: Vec<(&str, Value)>) -> Call {
        values
            .into_iter()
            .fold(Call::new(law(law_name)), |call, (field, value)| call.with(field, value))
    }

    fn unique(columns: &[&str]) -> Call {
        call("unique", vec![("columns", Value::columns(columns))])
    }

    fn not_null(column: &str) -> Call {
        call("not_null", vec![("column", Value::column(column))])
    }

    fn nulls_distinct(call: Call) -> Call {
        call.with("nulls_distinct", Value::Flag(true))
    }

    fn filtered(call: Call) -> Call {
        call.with("filtered", Value::Flag(true))
    }

    fn by(call: Call, pairs: &[(&str, &str)]) -> Call {
        call.with("by", Value::pairs(pairs))
    }

    fn table_t() -> Fixture {
        Fixture {
            law_subject: LawSubject::Query,
            ..fixture(&["t: a int, b text, copies int"], "t")
        }
    }

    #[test]
    fn labels_name_the_law_and_the_subject_table_in_axiom_form() {
        table_t().assert_labels(&[
            (LAW, &unique(&["a"]), "unique(a)"),
            (LAW, &unique(&["a", "b"]), "unique(a, b)"),
            (LAW, &nulls_distinct(unique(&["a", "b"])), "unique(a, b, nulls_distinct = true)"),
            (LAW, &unique(&["a"]).with("nulls_distinct", Value::Flag(false)), "unique(a)"),
            (LAW, &not_null("a"), "not_null(a)"),
            (AXIOM, &unique(&["a"]), "unique(public.t.a)"),
            (AXIOM, &unique(&["a", "b"]), "unique(public.t.a, public.t.b)"),
            (AXIOM, &nulls_distinct(unique(&["a"])), "unique(public.t.a, nulls_distinct = true)"),
            (AXIOM, &not_null("a"), "not_null(public.t.a)"),
        ]);
    }

    #[test]
    fn bind_rejects_a_bad_call() {
        let unknown_field =
            |field: &str| LawError::UnknownField { law: law("not_null"), field: field.to_owned() };
        let flag = Value::Flag(true);
        let mut cases = vec![
            (LAW, call("nope", vec![]), LawError::UnknownLaw { law: law("nope") }),
            (LAW, nulls_distinct(not_null("a")), unknown_field("nulls_distinct")),
            (LAW, not_null("a").with("table", Value::table("t")), unknown_field("table")),
            (LAW, call("not_null", vec![]), missing("not_null", "column")),
            (LAW, not_null("a").with("column", flag), wrong_kind("not_null", "column", "a column")),
            (LAW, unique(&[]), LawError::Ir(IrError::EmptyUniqueColumns)),
            (LAW, unique(&["a", "zz", "a"]), duplicate("a")),
        ];
        let kinds = [("columns", "a column list"), ("nulls_distinct", "true or false")];
        cases.extend(kinds.map(|(field, expected)| {
            let column_a = unique(&["a"]).with(field, Value::column("a"));
            (LAW, column_a, wrong_kind("unique", field, expected))
        }));
        table_t().assert_refuses(cases);
    }

    #[test]
    fn unique_names_an_unknown_column_as_its_subject_does() {
        for (form, expected) in [(LAW, "zz"), (AXIOM, "public.t.zz")] {
            let Err(LawError::Ir(IrError::UnknownColumn(column))) =
                table_t().bind(form, &unique(&["a", "zz"]))
            else {
                panic!("`unique(a, zz)` must name an unknown column in {form} form");
            };
            assert_eq!(column.to_string(), expected);
        }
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
        assert_eq!(duckdb(&law("unique")), Ok(DuckDb::Judges));
        assert_eq!(duckdb(&law("nope")), Err(LawError::UnknownLaw { law: law("nope") }));
    }

    #[test]
    fn bound_checks_the_form_before_the_fields_and_reports_an_unread_field() {
        let reads_nothing = law("reads_nothing");
        let unread = LawError::UnreadField { law: reads_nothing.clone(), field: "column".into() };
        let cases = [
            (Forms::Both, "column", unread),
            (Forms::Axiom, "nope", LawError::FormNotOpen { law: reads_nothing, form: LAW }),
        ];
        for (forms, field, expected) in cases {
            let def = LawDef::of::<ReadsNothing>(forms);
            let call = call("reads_nothing", vec![(field, Value::column("a"))]);
            let result = table_t()
                .site(LAW, |site| bound(&def, &call, site, |args| (def.probes)(args, site)));
            assert_eq!(result, Err(expected));
        }
    }

    #[test]
    fn bind_reports_an_ambiguous_output_column() {
        let catalog = table_t().catalog;
        let host = PublicHost { catalog: &catalog };
        let left = Relation::from_table(&catalog, &TableName::public("t")).unwrap();
        let right = left.clone().rename(&RelationName::new("r")).unwrap();
        let subject = left.join(JoinKind::Inner, right, always()).unwrap();
        let site = Site { subject: &subject, host: &host, form: LAW };
        let ambiguous = LawError::Ir(IrError::AmbiguousColumn(column("a")));
        assert_eq!(bind(&not_null("a"), &site), Err(ambiguous));
    }

    #[test]
    fn probes_validate_and_say_what_decisions_fixes() {
        let unique_says = says("a = {a}, b = {b}: {#copies} rows");
        let all: &[&str] = &["a", "b", "copies"];
        let copies = says("copies = {copies}: {#copies_1} rows");
        let cases: [(Call, &[&str], _); 4] = [
            (not_null("a"), all, says("a is NULL")),
            (unique(&["a", "b"]), all, unique_says.clone()),
            (nulls_distinct(unique(&["a", "b"])), all, unique_says),
            (unique(&["copies"]), &["copies", "copies_1"], copies),
        ];
        let t = table_t();
        for form in [LAW, AXIOM] {
            for (call, columns, says) in &cases {
                let probe = t.probe(form, call);
                assert_eq!(t.output_columns(&probe), *columns, "{call:?}");
                assert_eq!(probe.says, *says, "{call:?}");
            }
        }
    }

    #[test]
    fn axiom_subject_and_as_axiom_round_trip() {
        for table in [TableName::public("t"), TableName::qualified("Billing", "Order Items")] {
            let axiom = as_axiom(&not_null("a"), &table).unwrap();
            assert_eq!(axiom.get("table"), Some(&Value::Table(table.name().clone())));
            assert_eq!(axiom.get("schema"), Some(&Value::Schema(table.schema().clone())));
            assert_eq!(axiom.get("column"), Some(&Value::column("a")));
            assert_eq!(axiom_subject(&axiom), Ok(TableRef::of(&table)));
        }
    }

    #[test]
    fn axiom_subject_reads_an_absent_schema_as_none() {
        let bare = not_null("a").with("table", Value::table("t"));
        let public = Value::Schema(SchemaName::public());
        let schema_kind = wrong_kind("not_null", "schema", "a schema");
        let cases = [
            (bare.clone(), Ok(TableRef { schema: None, name: RelationName::new("t") })),
            (not_null("a"), Err(missing("not_null", "table"))),
            (not_null("a").with("schema", public), Err(missing("not_null", "table"))),
            (bare.with("schema", Value::column("public")), Err(schema_kind)),
        ];
        for (call, expected) in cases {
            assert_eq!(axiom_subject(&call), expected, "{call:?}");
        }
    }

    fn first_form(law: &LawName, example: &Example) -> Form {
        if example.query.is_some() {
            return LAW;
        }
        match forms(law).unwrap() {
            Forms::Law | Forms::Both => LAW,
            Forms::Axiom => AXIOM,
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
            if !forms.has(AXIOM) {
                continue;
            }
            let mut cases = examples(&law).unwrap();
            cases.retain(|example| example.forms(forms).contains(&AXIOM));
            assert!(!cases.is_empty(), "missing axiom examples for {law}");
            for mut example in cases {
                example.tables.iter_mut().for_each(|table| table.rows.clear());
                let verdict = verdict_from_holds(AXIOM, &example);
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

    fn words(list: &str) -> Vec<&str> {
        list.split_whitespace().collect()
    }

    #[test]
    fn names_list_the_laws_in_registry_order() {
        let registry = "unique not_null preserves_sum preserves_count foreign_key no_overlap \
                        at_most_once at_least_once finite";
        assert_eq!(names(), words(registry).into_iter().map(law).collect::<Vec<_>>());
        for law in &names() {
            assert_eq!(params(law).unwrap(), entry(law).unwrap().params);
        }
        assert_eq!(params(&law("nope")), Err(LawError::UnknownLaw { law: law("nope") }));
        for name in words("no_overlap preserves_sum preserves_count at_most_once at_least_once") {
            assert_eq!(forms(&law(name)), Ok(Forms::Both), "{name}");
        }
        assert_eq!(forms(&law("foreign_key")), Ok(Forms::Axiom));
    }

    fn foreign_key(child: &str, parent: &str, column: &str) -> Call {
        Call::new(law("foreign_key"))
            .with("child_column", Value::column(child))
            .with("parent_table", Value::table(parent))
            .with("parent_column", Value::column(column))
    }

    #[test]
    fn foreign_key_labels_probes_and_errors() {
        let family = fixture(&["child: parent_id int", "parent: id int"], "child");
        let call = foreign_key("parent_id", "parent", "id");
        let label = "foreign_key(public.child.parent_id -> public.parent.id)";
        family.assert_labels(&[(AXIOM, &call, label)]);
        let says = says("parent_id = {key} has no row in public.parent.id");
        assert_eq!(family.probe(AXIOM, &call).says, says);
        let nope = TableRef { schema: None, name: RelationName::new("nope") };
        family.assert_refuses(vec![
            (LAW, call.clone(), LawError::FormNotOpen { law: law("foreign_key"), form: LAW }),
            (AXIOM, foreign_key("parent_id", "nope", "id"), HostError::UnknownTable(nope).into()),
            (AXIOM, foreign_key("zz", "nope", "id"), unknown_column("child", "zz")),
        ]);
        let mismatch =
            IrError::ForeignKeyTypeMismatch { child: SqlType::Int, parent: SqlType::Text };
        let text_parent = fixture(&["child: parent_id int", "parent: id text"], "child");
        text_parent.assert_refuses(vec![(AXIOM, call, mismatch.into())]);
        let staff = fixture(&["t: id int, boss_id int"], "t");
        let probe = staff.probe(AXIOM, &foreign_key("boss_id", "t", "id"));
        assert_eq!(staff.output_columns(&probe), ["key"]);
    }

    fn preserves_sum(table: &str, input: &str, output: &str) -> Call {
        Call::new(law("preserves_sum"))
            .with("input_table", Value::table(table))
            .with("input_column", Value::column(input))
            .with("output_column", Value::column(output))
    }

    fn amount_to_total() -> Call {
        preserves_sum("orders", "amount", "total")
    }

    fn ledger() -> Fixture {
        fixture(&["orders: amount int", "out: total numeric"], "out")
    }

    fn one_column(column: &str, cell: CellValue) -> TableInstance {
        TableInstance {
            columns: vec![ColumnName::new(column)],
            rows: vec![Row { cells: vec![cell] }],
        }
    }

    #[test]
    fn preserves_sum_labels_in_both_forms() {
        let ledger = ledger();
        ledger.assert_labels(&[
            (LAW, &amount_to_total(), "preserves_sum(public.orders.amount -> total)"),
            (AXIOM, &amount_to_total(), "preserves_sum(public.orders.amount -> public.out.total)"),
        ]);
        let axiom = ledger.claim(AXIOM, &amount_to_total());
        assert_eq!(axiom.probes, ledger.claim(LAW, &amount_to_total()).probes);
        let tables = ["orders: customer_id int, amount int", "out: customer_id int, total numeric"];
        let keyed_ledger = fixture(&tables, "out");
        let filtered_sum = filtered(amount_to_total());
        let keyed = by(filtered_sum.clone(), &[("customer_id", "customer_id")]);
        let sum = "preserves_sum(public.orders.amount -> total";
        keyed_ledger.assert_labels(&[
            (LAW, &filtered_sum, format!("{sum}, filtered = true)")),
            (LAW, &keyed, format!("{sum}, by = customer_id, filtered = true)")),
        ]);
        let table = TableName::qualified("Billing", "Order Items");
        let quoted = preserves_sum("Order Items", "amount", "total")
            .with("input_schema", Value::schema("Billing"));
        let label = ledger.renamed("orders", &table).claim(LAW, &quoted).label;
        assert_eq!(label.text, format!("preserves_sum({table}.amount -> total)"));
    }

    #[test]
    fn preserves_sum_keeps_todays_type_errors() {
        let typed =
            fixture(&["orders: amount int, note text", "out: total numeric, label text"], "out");
        let mismatch = |context| {
            let expected = SqlType::Int;
            LawError::Ir(IrError::TypeMismatch { expected, actual: SqlType::Text, context })
        };
        let (input, output) =
            (TypeContext::PreservesSumInputColumn, TypeContext::PreservesSumOutputColumn);
        typed.assert_refuses(vec![
            (LAW, preserves_sum("orders", "note", "total"), mismatch(input)),
            (LAW, preserves_sum("orders", "amount", "label"), mismatch(output)),
            (LAW, preserves_sum("orders", "note", "label"), mismatch(input)),
        ]);
    }

    #[test]
    fn preserves_sum_reports_a_missing_or_wrong_table_and_refuses_filtered_in_an_axiom() {
        let no_table = Call::new(law("preserves_sum"))
            .with("input_column", Value::column("amount"))
            .with("output_column", Value::column("total"));
        let column_as_table = no_table.clone().with("input_table", Value::column("orders"));
        let table_as_schema = amount_to_total().with("input_schema", Value::table("public"));
        ledger().assert_refuses(vec![
            (LAW, no_table, missing("preserves_sum", "input_table")),
            (LAW, column_as_table, wrong_kind("preserves_sum", "input_table", "a table")),
            (LAW, table_as_schema, wrong_kind("preserves_sum", "input_schema", "a schema")),
            (AXIOM, filtered(amount_to_total()), in_axiom("preserves_sum")),
        ]);
    }

    #[test]
    fn preserves_sum_probes_validate_and_say_both_sums() {
        let orders = Fixture { subject: TableName::public("orders"), ..ledger() };
        let probe = orders.probe(LAW, &preserves_sum("orders", "amount", "amount"));
        assert_eq!(orders.output_columns(&probe), ["input", "output"]);
        let says = says("SUM(total) = {#output}, SUM(public.orders.amount) = {#input}");
        assert_eq!(ledger().probe(LAW, &amount_to_total()).says, says);
    }

    #[test]
    fn holds_reads_the_resolved_table() {
        let (public_orders, billing_orders) =
            (TableName::public("orders"), TableName::qualified("billing", "orders"));
        let mut ledger = ledger();
        let schema = ledger.catalog.tables[&public_orders].clone();
        ledger.catalog.tables.insert(billing_orders.clone(), schema);
        let five = CellValue::Numeric(Numeric::parse_output("5").expect("a numeric literal"));
        let dataset = BTreeMap::from([
            (billing_orders, one_column("amount", CellValue::Int(5))),
            (public_orders, one_column("amount", CellValue::Int(9))),
            (ledger.subject.clone(), one_column("total", five)),
        ]);
        let world = World::new(&dataset[&ledger.subject], &dataset);
        let billing = amount_to_total().with("input_schema", Value::schema("billing"));
        ledger.site(LAW, |site| {
            assert_eq!(holds(&billing, site, &world), Ok(true));
            assert_eq!(holds(&amount_to_total(), site, &world), Ok(false));
        });
    }

    #[test]
    fn foreign_key_and_preserves_sum_examples_are_the_planned_ones() {
        let names = |law_name| -> Vec<&str> {
            examples(&law(law_name)).unwrap().iter().map(|example| example.name).collect()
        };
        let foreign_key_examples = "empty_child empty_parent null_child_key null_parent_key \
                                    duplicate_children duplicate_parents missing_parent";
        assert_eq!(names("foreign_key"), words(foreign_key_examples));
        let preserves_sum_examples = "both_empty empty_output_zero_input empty_output \
            null_cells_are_skipped all_null_reads_as_zero duplicate_rows lost_row \
            int_against_numeric filtered_skips_null_and_false filtered_keeps_duplicates \
            filtered_skips_null_amounts filtered_empty_table where_without_filtered \
            filtered_on_the_summed_column by_both_empty by_matching_keys by_null_key_matches \
            by_null_key_only_in_input by_null_key_only_in_output by_lost_key by_extra_key \
            by_extra_zero_key by_two_keys_match by_two_keys_mismatch \
            by_int_and_numeric_keys_match by_int_and_numeric_keys_differ \
            by_filtered_skips_null_and_false by_filtered_empty";
        assert_eq!(names("preserves_sum"), words(preserves_sum_examples));
    }

    #[test]
    fn candidates_pair_columns_by_type() {
        let pair = fixture(&["child: id int, note text", "parent: id int, label text"], "child");
        let parent = |child: &str, column: &str| {
            foreign_key(child, "parent", column).with("parent_schema", Value::schema("public"))
        };
        assert_eq!(pair.candidates("foreign_key"), [parent("id", "id"), parent("note", "label")]);
        let input = |table: &str| {
            preserves_sum(table, "id", "id").with("input_schema", Value::schema("public"))
        };
        let offered = [
            input("child"),
            input("parent"),
            by(input("child"), &[("id", "id")]),
            by(input("child"), &[("id", "id"), ("note", "note")]),
            by(input("parent"), &[("id", "id")]),
            by(input("parent"), &[("id", "id"), ("label", "note")]),
        ];
        assert_eq!(pair.candidates("preserves_sum"), offered);
    }

    fn keyed_chain() -> Fixture {
        let tables = [
            "transactions: block_hash text, token text, status int",
            "blocks: hash text, token text, tx_count int, number int, total int, x int, b text",
            "orders: amount int, a int, b text",
        ];
        fixture(&tables, "blocks")
    }

    fn over_transactions(law_name: &str) -> Call {
        Call::new(law(law_name)).with("input_table", Value::table("transactions"))
    }

    fn tx_count(call: Call) -> Call {
        call.with("output_column", Value::column("tx_count"))
    }

    const COUNTING_LAWS: [&str; 3] = ["preserves_count", "at_most_once", "at_least_once"];

    #[test]
    fn counting_laws_print_arrows_keys_and_filters() {
        let chain = keyed_chain();
        for name in COUNTING_LAWS {
            let plain = over_transactions(name);
            let summing = tx_count(plain.clone());
            let keyed = by(summing.clone(), &[("block_hash", "hash")]);
            let by_token = filtered(by(plain.clone(), &[("token", "token")]));
            let (input, keys) =
                (format!("{name}(public.transactions"), "by = (block_hash -> hash)");
            chain.assert_labels(&[
                (LAW, &plain, format!("{input})")),
                (LAW, &summing, format!("{input} -> tx_count)")),
                (LAW, &keyed, format!("{input} -> tx_count, {keys})")),
                (LAW, &by_token, format!("{input}, by = token, filtered = true)")),
                (LAW, &filtered(plain.clone()), format!("{input}, filtered = true)")),
                (AXIOM, &plain, format!("{input})")),
                (AXIOM, &summing, format!("{input} -> public.blocks.tx_count)")),
                (AXIOM, &keyed, format!("{input} -> public.blocks.tx_count, {keys})")),
            ]);
        }
    }

    #[test]
    fn counting_laws_refuse_text_totals_filtered_axioms_and_mismatched_keys() {
        let chain = keyed_chain();
        for name in COUNTING_LAWS {
            let plain = over_transactions(name);
            let text_total = plain.clone().with("output_column", Value::column("token"));
            let not_summable = LawError::NotSummable {
                law: law(name),
                column: column("token"),
                actual: SqlType::Text,
            };
            let mismatched = by(plain.clone(), &[("block_hash", "number")]);
            let key_mismatch = LawError::KeyTypeMismatch {
                law: law(name),
                input: column("block_hash"),
                input_type: SqlType::Text,
                output: column("number"),
                output_type: SqlType::Int,
            };
            chain.assert_refuses(vec![
                (LAW, text_total.clone(), not_summable.clone()),
                (LAW, mismatched.clone(), key_mismatch.clone()),
                (LAW, tx_count(mismatched), key_mismatch),
                (AXIOM, text_total, not_summable),
                (AXIOM, filtered(plain.clone()), in_axiom(name)),
                (AXIOM, filtered(by(plain, &[("token", "token")])), in_axiom(name)),
            ]);
        }
    }

    #[test]
    fn by_reports_duplicate_key_columns() {
        let chain = keyed_chain();
        let keyed = |pairs: &[(&str, &str)]| by(over_transactions("preserves_count"), pairs);
        let hash_twice = keyed(&[("block_hash", "hash"), ("token", "hash")]);
        let block_hash_twice = keyed(&[("block_hash", "hash"), ("block_hash", "token")]);
        chain.assert_refuses(vec![
            (LAW, block_hash_twice, duplicate("block_hash")),
            (LAW, hash_twice, duplicate("hash")),
        ]);
        assert!(chain.bind(LAW, &keyed(&[("block_hash", "token"), ("token", "hash")])).is_ok());
    }

    #[test]
    fn preserves_sum_prints_its_keys_in_both_forms() {
        let sum = by(amount_to_total(), &[("a", "x"), ("b", "b")]);
        let keys = "by = (a -> x, b))";
        keyed_chain().assert_labels(&[
            (LAW, &sum, format!("preserves_sum(public.orders.amount -> total, {keys}")),
            (
                AXIOM,
                &sum,
                format!("preserves_sum(public.orders.amount -> public.blocks.total, {keys}"),
            ),
        ]);
    }

    #[test]
    fn keyed_claim_has_two_probes_with_keyed_sentences() {
        let counting = over_transactions("preserves_count");
        let input = "COUNT(*) FROM public.transactions = {#input}";
        let by_hash = tx_count(by(counting.clone(), &[("block_hash", "hash")]));
        let by_token_and_hash = by(counting, &[("token", "token"), ("block_hash", "hash")]);
        keyed_chain().assert_pairs_say(&[
            (by_hash, format!("key hash = {{k0}}: SUM(tx_count) = {{#output}}, {input}")),
            (
                by_token_and_hash,
                format!("key token = {{k0}}, hash = {{k1}}: COUNT(*) = {{#output}}, {input}"),
            ),
        ]);
    }

    fn candles() -> Fixture {
        let candles = "candles: token text, interval int, open_time int, close_time numeric, \
                       open_date date, close_at timestamp, live bool, blob opaque";
        fixture(&[candles], "candles")
    }

    fn no_overlap(start: &str, end: &str, by: Option<&[&str]>) -> Call {
        let call = Call::new(law("no_overlap"))
            .with("start", Value::column(start))
            .with("end", Value::column(end));
        match by {
            Some(by) => call.with("by", Value::columns(by)),
            None => call,
        }
    }

    fn open_to_close(by: &[&str]) -> Call {
        no_overlap("open_time", "close_time", Some(by))
    }

    #[test]
    fn no_overlap_labels() {
        let unkeyed = no_overlap("open_time", "close_time", None);
        let two_keys = open_to_close(&["token", "interval"]);
        let bounds = "public.candles.open_time, public.candles.close_time";
        candles().assert_labels(&[
            (LAW, &unkeyed, "no_overlap(open_time, close_time)".into()),
            (
                LAW,
                &open_to_close(&["token"]),
                "no_overlap(open_time, close_time, by = token)".into(),
            ),
            (LAW, &two_keys, "no_overlap(open_time, close_time, by = (token, interval))".into()),
            (AXIOM, &unkeyed, format!("no_overlap({bounds})")),
            (AXIOM, &open_to_close(&[]), format!("no_overlap({bounds})")),
            (AXIOM, &open_to_close(&["token"]), format!("no_overlap({bounds}, by = token)")),
        ]);
        let analytics = TableName::qualified("analytics", "candles");
        let expected = "no_overlap(analytics.candles.open_time, analytics.candles.close_time, \
                        by = (token, interval))";
        candles().renamed("candles", &analytics).assert_labels(&[(AXIOM, &two_keys, expected)]);
    }

    #[test]
    fn no_overlap_sentences() {
        let overlap = "[open_time, close_time): [{a0}, {a1}) overlaps [{b0}, {b1})";
        let token_and_interval = "key token = {a2}, interval = {a3}";
        let empty = "[open_time, open_time): [{a0}, {a0}) overlaps [{b0}, {b0})";
        candles().assert_pairs_say(&[
            (no_overlap("open_time", "close_time", None), overlap.to_owned()),
            (open_to_close(&["token", "interval"]), format!("{token_and_interval}: {overlap}")),
            (no_overlap("open_time", "open_time", None), empty.to_owned()),
            (open_to_close(&["open_time"]), format!("key open_time = {{a0}}: {overlap}")),
        ]);
    }

    #[test]
    fn no_overlap_candidates_bind() {
        let candles = candles();
        let offered = candles.candidates("no_overlap");
        let interval_to_open = |keys: Option<&[&str]>| no_overlap("interval", "open_time", keys);
        let first = [
            interval_to_open(None),
            interval_to_open(Some(&["token"])),
            interval_to_open(Some(&["token", "close_time"])),
        ];
        assert_eq!(offered[..3], first);
        assert_eq!(offered.len(), 9);
        for call in &offered {
            assert!(candles.bind(LAW, call).is_ok(), "{call:?}");
        }
    }

    #[test]
    fn no_overlap_errors() {
        let mut cases = Vec::new();
        for (name, actual) in
            [("token", SqlType::Text), ("live", SqlType::Bool), ("blob", SqlType::Opaque)]
        {
            let error =
                LawError::NotOrderable { law: law("no_overlap"), column: column(name), actual };
            cases.push((LAW, no_overlap(name, "open_time", None), error.clone()));
            cases.push((LAW, no_overlap("open_time", name, None), error));
        }
        let bounds = LawError::BoundTypeMismatch {
            law: law("no_overlap"),
            start: column("open_date"),
            start_type: SqlType::Date,
            end: column("close_at"),
            end_type: SqlType::Timestamp,
        };
        cases.extend([
            (LAW, no_overlap("open_date", "close_at", None), bounds),
            (LAW, open_to_close(&["token", "token"]), duplicate("token")),
            (LAW, no_overlap("open_time", "nope", None), unknown_column("candles", "nope")),
            (LAW, open_to_close(&["nope"]), unknown_column("candles", "nope")),
        ]);
        candles().assert_refuses(cases);
        assert!(candles().bind(LAW, &open_to_close(&["blob", "live"])).is_ok());
    }

    fn finite(column: &str) -> Call {
        Call::new(law("finite")).with("column", Value::column(column))
    }

    #[test]
    fn finite_prints_its_column_takes_only_numerics_and_offers_each_one() {
        let readings = "readings: x numeric, units int, ok bool, note text, day date, \
                        at timestamp, at_tz timestamptz, raw opaque, y numeric";
        let readings = fixture(&[readings], "readings");
        let columns = &readings.catalog.tables[&readings.subject].columns;
        let others = &columns[1..columns.len() - 1];
        for (form, label) in [(LAW, "finite(x)"), (AXIOM, "finite(public.readings.x)")] {
            readings.assert_labels(&[(form, &finite("x"), label)]);
            assert_eq!(readings.probe(form, &finite("x")).says, says("x is {x}"));
            let refused = others.iter().map(|other| {
                let (column, actual) = (other.name.clone(), other.ty.sql);
                let error = LawError::NotNumeric { law: law("finite"), column, actual };
                (form, finite(other.name.as_str()), error)
            });
            readings.assert_refuses(refused.collect());
        }
        assert_eq!(readings.candidates("finite"), [finite("x"), finite("y")]);
    }
}
