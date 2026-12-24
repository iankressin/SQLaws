#![cfg(test)]

use std::collections::BTreeSet;
use std::io::{self, ErrorKind};

use serde::Deserialize;
use serde::de::value::{Error as ValueError, MapDeserializer};
use sqlws_frontend::application::{
    AdapterColumn, AdapterTable, ApplicationQuery, AxiomCall, Call, LawCall, ParameterSpec,
    SchemaInput, Value, prepare, prepare_with_loader,
};
use sqlws_frontend::{
    Cutoff, FrontendError, NumericError, PreparedQuery, SchemaSpec, TextSpan, directive_laws,
    parse_schema_toml, prepare_query_with_loader,
};
use sqlws_ir::{
    Catalog, Claim, ColumnDef, ColumnName, ColumnRef, IrError, LawName, Literal,
    NumericTypmodError, SqlType, TableName, TableSchema, VerificationBound,
};
use sqlws_laws::{FilterRefusal, Form, LawError};

const TABLES: &str = r#"
[[tables]]
name = "orders"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "amount", type = "int" },
  { name = "price", type = "numeric(10,2)" },
]

[[tables]]
schema = "billing"
name = "orders"
columns = [{ name = "id", type = "int" }, { name = "amount", type = "int" }]

[[tables]]
name = "payments"
columns = [{ name = "order_id", type = "int" }, { name = "amount", type = "int" }]

[[tables]]
name = "prices"
columns = [
  { name = "plan_id", type = "int" },
  { name = "starts_at", type = "timestamptz" },
  { name = "ends_at", type = "timestamptz" },
]
"#;

const AXIOMS: [&str; 3] = [
    "kind = 'unique'\ntable = 'orders'\ncolumns = ['id']",
    "kind = 'foreign_key'\nchild_table = 'payments'\nchild_column = 'order_id'\n\
     parent_table = 'orders'\nparent_column = 'id'",
    "kind = 'no_overlap'\ntable = 'prices'\nstart = 'starts_at'\nend = 'ends_at'\n\
     by = ['plan_id']",
];

const BILLING_FIRST: &str = "[session]\nsearch_path = ['billing', 'public']\n";

const SELECT_ORDERS: &str = "SELECT id, amount FROM orders";

fn schema_toml(header: &str, axioms: &[&str]) -> String {
    let mut input = format!("{header}{TABLES}");
    for axiom in axioms {
        input.push_str("\n[[axioms]]\n");
        input.push_str(axiom);
        input.push('\n');
    }
    input
}

fn schema(header: &str, axioms: &[&str]) -> SchemaSpec {
    parse_schema_toml(&schema_toml(header, axioms)).expect("the test schema is valid")
}

fn law_call(entry: &str) -> Call {
    let LawCall(call) = toml::from_str(entry).unwrap_or_else(|err| panic!("{entry}: {err}"));
    call
}

fn axiom_call(entry: &str) -> Call {
    let AxiomCall(call) = toml::from_str(entry).unwrap_or_else(|err| panic!("{entry}: {err}"));
    call
}

fn call(law: &str, fields: &[(&str, Value)]) -> Call {
    let call = Call::new(LawName::new(law));
    fields.iter().fold(call, |call, (field, value)| call.with(field, value.clone()))
}

fn saved_query(name: &str) -> io::Result<String> {
    if name == "before.sql" {
        Ok(SELECT_ORDERS.to_owned())
    } else {
        Err(ErrorKind::NotFound.into())
    }
}

fn labels(claims: &[Claim]) -> Vec<&str> {
    claims.iter().map(|claim| claim.label.text.as_str()).collect()
}

fn unknown_column(name: &str) -> FrontendError {
    let source = IrError::UnknownColumn(ColumnRef::unqualified(ColumnName::new(name)));
    FrontendError::Ir { source, span: None }
}

const EQUIVALENT_LAWS: [[&str; 3]; 22] = [
    ["unique(id)", "kind = 'unique'\ncolumns = ['id']", SELECT_ORDERS],
    [
        "unique(id, amount, nulls_distinct = true)",
        "kind = 'unique'\ncolumns = ['id', 'amount']\nnulls_distinct = true",
        SELECT_ORDERS,
    ],
    [
        "unique(\"Order ID\")",
        "kind = 'unique'\ncolumns = ['Order ID']",
        "SELECT id AS \"Order ID\" FROM orders",
    ],
    ["not_null(amount)", "kind = 'not_null'\ncolumn = 'amount'", SELECT_ORDERS],
    ["finite(price)", "kind = 'finite'\ncolumn = 'price'", "SELECT price FROM orders"],
    [
        "preserves_sum(orders.amount -> total, by = (id -> \"orderId\"))",
        "kind = 'preserves_sum'\ninput_table = 'orders'\ninput_column = 'amount'\n\
         output_column = 'total'\nby = [['id', 'orderId']]",
        "SELECT id AS \"orderId\", SUM(amount) AS total FROM orders GROUP BY id",
    ],
    [
        "preserves_count(payments -> payment_count, by = (order_id -> id))",
        "kind = 'preserves_count'\ninput_table = 'payments'\noutput_column = 'payment_count'\n\
         by = [['order_id', 'id']]",
        "SELECT o.id, COUNT(p.order_id) AS payment_count FROM orders o \
         LEFT JOIN payments p ON o.id = p.order_id GROUP BY o.id",
    ],
    [
        "preserves_sum(orders.amount + billing.orders.amount -> total)",
        "kind = 'preserves_sum'\ninput_table = 'orders'\ninput_column = 'amount'\n\
         more_inputs = [{ schema = 'billing', table = 'orders', column = 'amount' }]\n\
         output_column = 'total'",
        "SELECT COALESCE((SELECT SUM(amount) FROM orders), 0) \
         + COALESCE((SELECT SUM(amount) FROM billing.orders), 0) AS total",
    ],
    [
        "preserves_count(orders + payments, by = amount)",
        "kind = 'preserves_count'\ninput_table = 'orders'\n\
         more_inputs = [{ table = 'payments' }]\nby = [['amount', 'amount']]",
        "SELECT amount FROM orders UNION ALL SELECT amount FROM payments",
    ],
    [
        "preserves_count(orders, filtered = true)",
        "kind = 'preserves_count'\ninput_table = 'orders'\nfiltered = true",
        "SELECT id FROM orders WHERE amount > 0",
    ],
    [
        "preserves_count(orders, filtered = false)",
        "kind = 'preserves_count'\ninput_table = 'orders'\nfiltered = false",
        SELECT_ORDERS,
    ],
    [
        "at_most_once(orders, by = id)",
        "kind = 'at_most_once'\ninput_table = 'orders'\nby = [['id', 'id']]",
        SELECT_ORDERS,
    ],
    [
        "at_least_once(billing.orders)",
        "kind = 'at_least_once'\ninput_schema = 'billing'\ninput_table = 'orders'",
        "SELECT id FROM billing.orders",
    ],
    [
        "no_overlap(starts_at, ends_at)",
        "kind = 'no_overlap'\nstart = 'starts_at'\nend = 'ends_at'",
        "SELECT starts_at, ends_at FROM prices",
    ],
    [
        "no_overlap(starts_at, ends_at, by = plan_id)",
        "kind = 'no_overlap'\nstart = 'starts_at'\nend = 'ends_at'\nby = ['plan_id']",
        "SELECT plan_id, starts_at, ends_at FROM prices",
    ],
    ["returns(columns = 2)", "kind = 'returns'\noutput = 2", SELECT_ORDERS],
    [
        "returns(id, \"Total\")",
        "kind = 'returns'\noutput = ['id', 'Total']",
        "SELECT id, amount AS \"Total\" FROM orders",
    ],
    [
        "returns(id integer, price numeric(10,2))",
        "kind = 'returns'\noutput = [['id', 'int'], ['price', 'numeric(10,2)']]",
        "SELECT id, price FROM orders",
    ],
    ["same_as(\"before.sql\")", "kind = 'same_as'\nreference = 'before.sql'", SELECT_ORDERS],
    [
        "deterministic()",
        "kind = 'deterministic'",
        "SELECT id, amount FROM orders ORDER BY amount LIMIT 1",
    ],
    [
        "on_empty(zero)",
        "kind = 'on_empty'\nexpected = 'zero'",
        "SELECT COUNT(*) AS total FROM orders",
    ],
    ["safe_division()", "kind = 'safe_division'", "SELECT amount / id AS ratio FROM orders"],
];

#[test]
fn separate_laws_prepare_the_same_query_as_their_directives_for_every_law() {
    let schema = schema("max_bound = 4\n", &AXIOMS);
    let mut covered = BTreeSet::new();
    for [directive, entry, select] in EQUIVALENT_LAWS {
        let call = law_call(entry);
        let annotated = format!("-- @law {directive}\n{select}");
        let plain = format!("-- case {directive}\n{select}");
        let declared = prepare_query_with_loader(&annotated, &schema, None, saved_query);
        let laws = std::slice::from_ref(&call);
        let separate = prepare_with_loader(&plain, &schema, laws, None, saved_query);
        assert!(separate.is_ok(), "`{directive}` gave {separate:?}");
        assert_eq!(separate, declared, "`{directive}`");
        let scoped = |query: Result<PreparedQuery, _>| query.map(PreparedQuery::into_scoped_specs);
        assert_eq!(scoped(separate), scoped(declared), "`{directive}`");
        covered.insert(call.law().clone());
    }
    let every_law: BTreeSet<LawName> = directive_laws().into_iter().collect();
    assert_eq!(covered, every_law);
}

#[test]
fn unaliased_left_join_groups_keep_the_flat_plan_and_column_scopes() {
    let schema = schema("", &AXIOMS);
    let laws = [call("not_null", &[("column", Value::column("id"))])];
    let check = |from| prepare(&format!("SELECT o.id, p.amount FROM {from}"), &schema, &laws, None);
    let join = "orders o LEFT JOIN payments p ON p.order_id = o.id";
    let next = "LEFT JOIN orders other ON other.id = p.order_id";
    let flat = check(format!("{join} {next}")).unwrap();
    assert_eq!(check(format!("(({join}) {next})")), Ok(flat));
    assert!(check(format!("({join}) AS grouped")).is_err());
    assert!(check(format!("({join}) LEFT JOIN orders o ON o.id = p.order_id")).is_err());
    let right = "orders o LEFT JOIN (payments p JOIN orders t ON p.order_id = t.id) ON o.id = t.id";
    assert!(check(right.to_owned()).is_err());
}

#[test]
fn a_parsed_query_describes_its_columns_and_binds_by_what_each_law_reads() {
    let schema = schema("", &[]);
    let sql = "SELECT id::text AS label FROM orders";
    let returns = law_call("kind = 'returns'\noutput = [['label', 'text']]");
    let described = std::slice::from_ref(&returns);
    let query = ApplicationQuery::parse(sql, &schema, described).expect("the columns have types");
    let columns: Vec<_> = query
        .output_schema()
        .expect("the query retains its selected fields")
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column.ty.sql))
        .collect();
    assert_eq!(columns, [("label", SqlType::Text)]);

    let unique = law_call("kind = 'unique'\ncolumns = ['label']");
    let prepared = query.bind(None);
    assert!(prepared.is_ok(), "{prepared:?}");
    assert_eq!(prepared, prepare(sql, &schema, described, None));
    for laws in [vec![unique.clone()], vec![returns.clone(), unique.clone()], vec![unique, returns]]
    {
        let refused =
            ApplicationQuery::parse(sql, &schema, &laws).and_then(|query| query.bind(None));
        assert!(refused.is_err(), "{laws:?}");
        assert_eq!(refused, prepare(sql, &schema, &laws, None), "{laws:?}");
    }
}

#[test]
fn separate_laws_read_reference_queries_through_the_loader() {
    let schema = schema("", &[]);
    let laws = [law_call("kind = 'same_as'\nreference = 'before.sql'")];
    let parse =
        || ApplicationQuery::parse(SELECT_ORDERS, &schema, &laws).expect("the query lowers");
    let loaded = parse().bind_with_loader(None, saved_query);
    assert!(loaded.is_ok(), "{loaded:?}");
    assert_eq!(loaded, prepare_with_loader(SELECT_ORDERS, &schema, &laws, None, saved_query));

    let refused = |reason: &str| -> Result<PreparedQuery, FrontendError> {
        let path = "before.sql".to_owned();
        let span = TextSpan { offset: 0, len: SELECT_ORDERS.len() };
        Err(FrontendError::ReferenceQuery { path, reason: reason.to_owned(), span })
    };
    let no_loader = refused("no reference loader was supplied");
    assert_eq!(parse().bind(None), no_loader);
    assert_eq!(prepare(SELECT_ORDERS, &schema, &laws, None), no_loader);
    let denied = prepare_with_loader(SELECT_ORDERS, &schema, &laws, None, |_| {
        Err(io::Error::other("access denied"))
    });
    assert_eq!(denied, refused("access denied"));
    let empty = prepare_with_loader(SELECT_ORDERS, &schema, &laws, None, |_| Ok(String::new()));
    assert_eq!(empty, refused("query contains no SQL statement"));
}

#[test]
fn separate_laws_check_cutoffs_at_bind_time_on_both_sides() {
    let schema = schema("max_bound = 3\n", &[]);
    let laws = [law_call("kind = 'same_as'\nreference = 'before.sql'")];
    let limited = "SELECT id, amount FROM orders ORDER BY amount LIMIT 3";
    for (sql, reference, path) in
        [(limited, SELECT_ORDERS, None), (SELECT_ORDERS, limited, Some("before.sql"))]
    {
        let bind = |bound| {
            let parsed = ApplicationQuery::parse(sql, &schema, &laws).unwrap();
            parsed.bind_with_loader(bound, |_| Ok(format!("-- @bound 99\n{reference}")))
        };
        for bound in [None, VerificationBound::new(2)] {
            let expected = FrontendError::InsufficientCutoffBound {
                law: LawName::new("same_as"),
                reference: path.map(str::to_owned),
                cutoff: Cutoff::Limit(3),
                bound: bound.unwrap_or_else(|| schema.default_max_bound()),
                required: VerificationBound::new(4),
                span: TextSpan { offset: 0, len: sql.len() },
            };
            assert_eq!(bind(bound).unwrap_err(), expected, "{sql}");
        }
        let prepared = bind(VerificationBound::new(4)).unwrap();
        assert_eq!(prepared.spec.max_bound.get(), 4);
        assert!(prepared.spec.laws[0].prerequisite.is_some());
    }
}

#[test]
fn a_fixed_limit_uses_its_parameter_value_for_cutoff_coverage() {
    let schema = schema("max_bound = 4\n", &[]);
    let laws = [call("deterministic", &[])];
    let sql = "SELECT id FROM orders ORDER BY amount LIMIT $1";
    let bind = |limit| {
        let params = [ParameterSpec {
            position: std::num::NonZeroUsize::MIN,
            name: None,
            ty: None,
            nullable: None,
            fixed: Some(Literal::Int(limit)),
        }];
        ApplicationQuery::parse_with_params(sql, &schema, &laws, &params).unwrap().bind(None)
    };
    for limit in [0, 3] {
        assert_eq!(bind(limit).unwrap().spec.max_bound.get(), 4);
    }
    let error = bind(4).unwrap_err();
    assert!(error.to_string().contains("bound to at least 5"), "{error}");
}

#[test]
fn separate_laws_keep_their_order_and_take_the_given_or_the_default_bound() {
    let schema = schema("max_bound = 5\n", &[]);
    let laws = [
        call("not_null", &[("column", Value::column("id"))]),
        call("unique", &[("columns", Value::columns(&["id", "amount"]))]),
        call("not_null", &[("column", Value::column("amount"))]),
    ];
    for (bound, expected) in [(None, 5), (VerificationBound::new(9), 9)] {
        let sql = format!("-- monthly report\n{SELECT_ORDERS}");
        let prepared = prepare(&sql, &schema, &laws, bound).expect("the laws bind");
        assert_eq!(prepared.spec.max_bound.get(), expected);
        let expected = ["not_null(id)", "unique(id, amount)", "not_null(amount)"];
        assert_eq!(labels(&prepared.spec.laws), expected);
    }
}

#[test]
fn empty_law_lists_and_directives_next_to_separate_laws_are_refused() {
    let schema = schema("", &[]);
    let laws = [call("unique", &[("columns", Value::columns(&["id"]))])];
    assert_eq!(prepare(SELECT_ORDERS, &schema, &[], None), Err(FrontendError::NoLawsDeclared));
    let cases = [
        ("-- @law unique(id)", "@law unique(id)"),
        ("-- @bound 7", "@bound 7"),
        ("-- @bound 7\n-- @law unique(id)", "@bound 7"),
        ("-- @law unique(id)\n-- @bound 7", "@law unique(id)"),
    ];
    for (header, spanned) in cases {
        let sql = format!("{header}\n{SELECT_ORDERS}");
        for laws in [laws.as_slice(), &[]] {
            let err = prepare(&sql, &schema, laws, None).expect_err(header);
            assert!(matches!(err, FrontendError::UnsupportedConstruct { .. }), "{err:?}");
            let span = err.span().expect("the directive has a span");
            assert_eq!(sql.get(span.offset..span.offset + span.len), Some(spanned), "{header}");
        }
    }
    let late = format!("{SELECT_ORDERS}\n-- @law unique(id)");
    let err = prepare(&late, &schema, &laws, None).expect_err("a late directive");
    assert!(matches!(err, FrontendError::DirectiveAfterSql { .. }), "{err:?}");
}

#[test]
fn separate_laws_that_do_not_fit_the_registry_or_the_query_are_typed_errors_without_spans() {
    let law = |source| FrontendError::Law { source, span: None };
    let (unique, id) = (LawName::new("unique"), ("columns", Value::columns(&["id"])));
    let foreign_key = [
        ("child_column", Value::column("id")),
        ("parent_table", Value::table("orders")),
        ("parent_column", Value::column("id")),
    ];
    let wrong_kind =
        LawError::WrongKind { law: unique.clone(), field: "columns", expected: "a column list" };
    let cases = [
        (call("uniq", &[]), law(LawError::UnknownLaw { law: LawName::new("uniq") })),
        (
            call("foreign_key", &foreign_key),
            law(LawError::FormNotOpen { law: LawName::new("foreign_key"), form: Form::Law }),
        ),
        (
            call("unique", &[id.clone(), ("table", Value::table("orders"))]),
            law(LawError::UnknownField { law: unique.clone(), field: "table".to_owned() }),
        ),
        (
            call("unique", &[]),
            law(LawError::MissingField { law: unique.clone(), field: "columns" }),
        ),
        (call("unique", &[("columns", Value::column("id"))]), law(wrong_kind)),
        (
            call("unique", &[("columns", Value::columns(&[]))]),
            FrontendError::Ir { source: IrError::EmptyUniqueColumns, span: None },
        ),
        (call("not_null", &[("column", Value::column("missing"))]), unknown_column("missing")),
    ];
    let schema = schema("", &[]);
    for (refused, expected) in cases {
        let laws = [call("unique", std::slice::from_ref(&id)), refused];
        assert_eq!(prepare(SELECT_ORDERS, &schema, &laws, None), Err(expected), "{laws:?}");
    }
}

#[test]
fn omitted_schemas_in_laws_follow_the_search_path() {
    let schema = schema(BILLING_FIRST, &[]);
    let sum = [
        ("input_table", Value::table("orders")),
        ("input_column", Value::column("amount")),
        ("output_column", Value::column("amount")),
    ];
    let entry = "kind = 'preserves_sum'\ninput_table = 'orders'\ninput_column = 'amount'\n\
                 output_column = 'amount'";
    let built = call("preserves_sum", &sum);
    assert_eq!(law_call(entry), built);
    let prepared = prepare("SELECT amount FROM orders", &schema, &[built], None);
    let expected = ["preserves_sum(billing.orders.amount -> amount)"];
    assert_eq!(labels(&prepared.expect("the law binds").spec.laws), expected);
}

#[test]
fn omitted_schemas_in_axioms_mean_public_whatever_the_search_path() {
    let base = schema(BILLING_FIRST, &[]);
    let from_toml = schema(BILLING_FIRST, &AXIOMS);
    let built = [
        call("unique", &[("table", Value::table("orders")), ("columns", Value::columns(&["id"]))]),
        call(
            "foreign_key",
            &[
                ("child_table", Value::table("payments")),
                ("child_column", Value::column("order_id")),
                ("parent_table", Value::table("orders")),
                ("parent_column", Value::column("id")),
            ],
        ),
        call(
            "no_overlap",
            &[
                ("table", Value::table("prices")),
                ("start", Value::column("starts_at")),
                ("end", Value::column("ends_at")),
                ("by", Value::columns(&["plan_id"])),
            ],
        ),
    ];
    assert_eq!(base.with_axioms(&built), Ok(from_toml.clone()));
    assert_eq!(base.with_axioms(&AXIOMS.map(axiom_call)), Ok(from_toml.clone()));
    let expected = [
        "unique(public.orders.id)",
        "foreign_key(public.payments.order_id -> public.orders.id)",
        "no_overlap(public.prices.starts_at, public.prices.ends_at, by = plan_id)",
    ];
    assert_eq!(labels(from_toml.axioms()), expected);

    let qualified = call(
        "unique",
        &[
            ("schema", Value::schema("billing")),
            ("table", Value::table("orders")),
            ("columns", Value::columns(&["id"])),
        ],
    );
    let derived = base.with_axioms(&[qualified]).expect("the axiom binds");
    assert_eq!(labels(derived.axioms()), ["unique(billing.orders.id)"]);
}

#[test]
fn with_axioms_adds_to_a_copy_and_leaves_the_base_and_its_siblings_alone() {
    let [unique, foreign_key, no_overlap] = AXIOMS;
    let base = schema("max_bound = 2\n", &[unique]);
    let untouched = base.clone();
    let billing = base.with_axioms(&[axiom_call(no_overlap)]).expect("the axiom binds");
    let paying = base.with_axioms(&[axiom_call(foreign_key)]).expect("the axiom binds");
    assert_eq!(base, untouched);
    assert_eq!(base.with_axioms(&[]), Ok(untouched));
    assert_eq!(billing, schema("max_bound = 2\n", &[unique, no_overlap]));
    assert_eq!(paying, schema("max_bound = 2\n", &[unique, foreign_key]));
    assert_eq!(
        billing.with_axioms(&[axiom_call(foreign_key)]),
        Ok(schema("max_bound = 2\n", &[unique, no_overlap, foreign_key]))
    );

    let laws = [call("not_null", &[("column", Value::column("plan_id"))])];
    let axioms = |schema: &SchemaSpec| {
        let prepared = prepare("SELECT plan_id FROM prices", schema, &laws, None);
        prepared.expect("the law binds").spec.axioms.len()
    };
    assert_eq!([axioms(&base), axioms(&billing), axioms(&paying)], [0, 1, 0]);
}

#[test]
fn with_axioms_refuses_calls_that_do_not_bind() {
    let base = schema(BILLING_FIRST, &[]);
    let unknown_table = IrError::UnknownTable(TableName::public("missing").qualifier());
    let in_public = TableName::public("orders").qualifier();
    let missing_column = ColumnRef::qualified(in_public, ColumnName::new("missing"));
    let ir = |source| FrontendError::Ir { source, span: None };
    let law = |source| FrontendError::Law { source, span: None };
    let count = LawName::new("preserves_count");
    let filtered = [
        ("output_table", Value::table("payments")),
        ("input_table", Value::table("orders")),
        ("filtered", Value::Flag(true)),
    ];
    let on = |table, column| {
        call("not_null", &[("table", Value::table(table)), ("column", Value::column(column))])
    };
    let cases = [
        (on("missing", "id"), ir(unknown_table)),
        (on("orders", "missing"), ir(IrError::UnknownColumn(missing_column))),
        (call("uniq", &[]), law(LawError::UnknownLaw { law: LawName::new("uniq") })),
        (
            call("not_null", &[("column", Value::column("id"))]),
            law(LawError::MissingField { law: LawName::new("not_null"), field: "table" }),
        ),
        (
            call("preserves_count", &filtered),
            law(LawError::FilteredRefused { law: count, reason: FilterRefusal::InAxiom }),
        ),
    ];
    for (refused, expected) in cases {
        assert_eq!(base.with_axioms(std::slice::from_ref(&refused)), Err(expected), "{refused:?}");
    }
}

const LAW_FORMS: &str = "`unique`, `not_null`, `preserves_sum`, `preserves_count`, `no_overlap`, \
     `at_most_once`, `at_least_once`, `finite`, `returns`, `same_as`, `deterministic`, `on_empty`, \
     `safe_division`";

#[test]
fn flat_laws_with_unknown_names_fields_or_kinds_are_refused() {
    let axiom_only = format!("unknown variant `foreign_key`, expected one of {LAW_FORMS}");
    let cases = [
        ("columns = ['id']", "missing field `kind`"),
        ("kind = 1", "invalid type for `kind`: expected a string"),
        ("kind = 'foreign_key'\nchild_column = 'id'", axiom_only.as_str()),
        ("kind = 'unique'", "missing field `columns`"),
        (
            "kind = 'unique'\ncolumns = ['id']\ntable = 'orders'",
            "unknown field `table`, expected `columns` or `nulls_distinct`",
        ),
        (
            "kind = 'not_null'\ncolumn = 'id'\nbecause = 'the key is required'",
            "unknown field `because`, expected `column`",
        ),
        (
            "kind = 'unique'\ncolumns = 'id'",
            "invalid type for `columns`: expected an array of strings",
        ),
        ("kind = 'not_null'\ncolumn = ''", "column name cannot be empty"),
        (
            "kind = 'preserves_count'\ninput_table = 'orders'\nby = ['id']",
            "invalid type for `by`: expected an array of [from, to] string pairs",
        ),
        (
            "kind = 'returns'\noutput = [['id', 'uuid']]",
            "unknown variant `uuid`, expected one of `int`, `bool`, `text`, `date`, `timestamp`, \
             `timestamptz`, `numeric`, `opaque`",
        ),
        (
            "kind = 'returns'\noutput = [['id', 'numeric(x)']]",
            "invalid type \"numeric(x)\": expected \"numeric(p)\" or \"numeric(p,s)\" with an \
             unsigned integer precision p and an integer scale s",
        ),
    ];
    for (entry, expected) in cases {
        let err = toml::from_str::<LawCall>(entry).expect_err(entry);
        assert_eq!(err.message(), expected, "{entry}");
    }
}

#[test]
fn flat_declarations_refuse_a_repeated_field() {
    let entry = [("kind", "not_null"), ("table", "orders"), ("column", "id"), ("column", "amount")];
    let repeated = || MapDeserializer::<_, ValueError>::new(entry.into_iter());
    let expected = "duplicate field `column`";
    assert_eq!(LawCall::deserialize(repeated()).unwrap_err().to_string(), expected);
    assert_eq!(AxiomCall::deserialize(repeated()).unwrap_err().to_string(), expected);
}

#[test]
fn schema_input_builds_the_schema_that_the_toml_loader_builds() {
    let settings = "max_bound = 6\n[session]\nsearch_path = ['billing']\ntime_zone = '+05:30'\n\
                    date_order = 'DMY'\ntext_collation = 'builtin_c_utf8'\n\
                    opaque_nulls = 'scalar'\n";
    let invalid = ["max_bound = 0", "max_bound = 2", "tables = []"].map(str::to_owned);
    let valid = [schema_toml("", &[]), schema_toml(settings, &AXIOMS)];
    for text in valid.iter().chain(&invalid) {
        let table: toml::Table = toml::from_str(text).expect("the test schemas are TOML");
        let input = SchemaInput::deserialize(toml::Value::Table(table)).expect("a schema table");
        assert_eq!(input.build(), parse_schema_toml(text), "{text}");
    }
    assert!(valid.iter().all(|text| parse_schema_toml(text).is_ok()));
    assert!(invalid.iter().all(|text| parse_schema_toml(text).is_err()));
    let err = toml::from_str::<SchemaInput>("version = 1").expect_err("an unknown key");
    assert!(err.message().starts_with("unknown field `version`"), "{err}");
}

fn adapter_table(schema: Option<&str>, name: &str, columns: &[(&str, &str, bool)]) -> AdapterTable {
    let column = |&(name, ty, nullable): &(&str, &str, bool)| AdapterColumn {
        name: name.to_owned(),
        ty: ty.to_owned(),
        nullable,
    };
    AdapterTable {
        schema: schema.map(str::to_owned),
        name: name.to_owned(),
        columns: columns.iter().map(column).collect(),
    }
}

fn adapter_tables() -> [AdapterTable; 4] {
    let orders = [("id", "int", false), ("amount", "int", true), ("price", "numeric(10,2)", true)];
    let prices = [
        ("plan_id", "int", true),
        ("starts_at", "timestamptz", true),
        ("ends_at", "timestamptz", true),
    ];
    [
        adapter_table(None, "orders", &orders),
        adapter_table(Some("billing"), "orders", &[("id", "int", true), ("amount", "int", true)]),
        adapter_table(None, "payments", &[("order_id", "int", true), ("amount", "int", true)]),
        adapter_table(None, "prices", &prices),
    ]
}

fn build_adapter(
    tables: impl IntoIterator<Item = AdapterTable>,
    axioms: Vec<AxiomCall>,
) -> Result<SchemaSpec, FrontendError> {
    SchemaInput::from_tables(tables, axioms).expect("valid names and types").build()
}

#[test]
fn adapter_tables_build_the_schema_that_the_toml_loader_builds() {
    let read = AXIOMS.map(|entry| AxiomCall(axiom_call(entry)));
    let without_schemas = [
        call("unique", &[("table", Value::table("orders")), ("columns", Value::columns(&["id"]))]),
        call(
            "foreign_key",
            &[
                ("child_table", Value::table("payments")),
                ("child_column", Value::column("order_id")),
                ("parent_table", Value::table("orders")),
                ("parent_column", Value::column("id")),
            ],
        ),
        call(
            "no_overlap",
            &[
                ("table", Value::table("prices")),
                ("start", Value::column("starts_at")),
                ("end", Value::column("ends_at")),
                ("by", Value::columns(&["plan_id"])),
            ],
        ),
    ]
    .map(AxiomCall);
    assert_eq!(build_adapter(adapter_tables(), Vec::new()), Ok(schema("", &[])));
    for axioms in [read, without_schemas] {
        let built = build_adapter(adapter_tables(), axioms.clone().into());
        assert_eq!(built, Ok(schema("", &AXIOMS)), "{axioms:?}");
    }
}

#[test]
fn adapter_columns_read_every_type_as_the_toml_loader_does() {
    let named = ["int", "bool", "text", "date", "timestamp", "timestamptz", "numeric", "opaque"];
    let modified = ["numeric(10)", "numeric(10,2)", "numeric( 3 , 5 )", "numeric(2,-3)"];
    for ty in named.into_iter().chain(modified) {
        for nullable in [false, true] {
            let toml = format!(
                "[[tables]]\nname = 't'\n\
                 columns = [{{ name = 'c', type = '{ty}', nullable = {nullable} }}]"
            );
            let expected = parse_schema_toml(&toml).expect(ty);
            let built = build_adapter([adapter_table(None, "t", &[("c", ty, nullable)])], vec![]);
            assert_eq!(built, Ok(expected), "{ty} {nullable}");
        }
    }
}

#[test]
fn adapter_tables_refuse_invalid_names_and_types() {
    let unsupported = |construct: &str| FrontendError::UnsupportedConstruct {
        construct: construct.to_owned(),
        span: None,
    };
    let typmod = |source| FrontendError::InvalidNumeric {
        source: NumericError::InvalidTypmod(source),
        span: None,
    };
    let unknown = |ty: &str| {
        unsupported(&format!(
            "column type `{ty}`, expected one of `int`, `bool`, `text`, `date`, `timestamp`, \
             `timestamptz`, `numeric`, `opaque`"
        ))
    };
    let malformed = |ty: &str| {
        unsupported(&format!(
            "column type `{ty}`, expected `numeric(p)` or `numeric(p,s)` with an unsigned integer \
             precision p and an integer scale s"
        ))
    };
    let column = |name, ty| adapter_table(None, "t", &[("id", "int", false), (name, ty, true)]);
    let cases = [
        (adapter_table(Some(""), "t", &[]), unsupported("empty schema name")),
        (adapter_table(Some("a\0b"), "t", &[]), unsupported("schema name with a NUL byte")),
        (adapter_table(None, "", &[]), unsupported("empty table name")),
        (adapter_table(None, "a\0b", &[]), unsupported("table name with a NUL byte")),
        (column("", "int"), unsupported("empty column name")),
        (column("a\0b", "int"), unsupported("column name with a NUL byte")),
        (column("c", "uuid"), unknown("uuid")),
        (column("c", "INT"), unknown("INT")),
        (column("c", "opaque(10)"), unknown("opaque(10)")),
        (column("c", "numeric(x)"), malformed("numeric(x)")),
        (column("c", "numeric(5,)"), malformed("numeric(5,)")),
        (column("c", "numeric(0)"), typmod(NumericTypmodError::PrecisionOutOfRange(0))),
        (column("c", "numeric(5,1001)"), typmod(NumericTypmodError::ScaleOutOfRange(1001))),
    ];
    for (table, expected) in cases {
        let tables = [adapter_table(None, "valid", &[("id", "int", false)]), table.clone()];
        let refused = SchemaInput::from_tables(tables, Vec::new()).expect_err("an invalid table");
        assert_eq!(refused, expected, "{table:?}");
    }
}

#[test]
fn adapter_schemas_refuse_the_catalogs_and_axioms_that_the_toml_loader_refuses() {
    let ir = |source| FrontendError::Ir { source, span: None };
    let orders = |schema| adapter_table(schema, "orders", &[("id", "int", false)]);
    let repeated = adapter_table(None, "t", &[("id", "int", false), ("id", "text", true)]);
    let not_null = |table, column| {
        let fields = [("table", Value::table(table)), ("column", Value::column(column))];
        vec![AxiomCall(call("not_null", &fields))]
    };
    let unknown_column =
        ColumnRef::qualified(TableName::public("orders").qualifier(), ColumnName::new("missing"));
    let cases = [
        (vec![], vec![], FrontendError::EmptyCatalog),
        (
            vec![orders(None), orders(Some("public"))],
            vec![],
            FrontendError::DuplicateTableName(TableName::public("orders")),
        ),
        (vec![repeated], vec![], ir(IrError::DuplicateColumnName(ColumnName::new("id")))),
        (
            vec![orders(Some("billing"))],
            not_null("orders", "id"),
            ir(IrError::UnknownTable(TableName::public("orders").qualifier())),
        ),
        (
            vec![orders(None)],
            not_null("orders", "missing"),
            ir(IrError::UnknownColumn(unknown_column)),
        ),
    ];
    for (tables, axioms, expected) in cases {
        let description = format!("{tables:?} {axioms:?}");
        assert_eq!(build_adapter(tables, axioms), Err(expected), "{description}");
    }
}

#[test]
fn from_catalog_takes_the_toml_defaults_and_validates_the_catalog() {
    let from_toml = schema("", &[]);
    let built = SchemaSpec::from_catalog(from_toml.catalog().clone());
    assert_eq!(built, Ok(from_toml));

    let column =
        || ColumnDef { name: ColumnName::new("id"), ty: SqlType::Int.into(), nullable: false };
    let repeated = TableSchema { columns: vec![column(), column()] };
    let repeated = Catalog { tables: [(TableName::public("orders"), repeated)].into() };
    let source = IrError::DuplicateColumnName(ColumnName::new("id"));
    assert_eq!(SchemaSpec::from_catalog(Catalog::default()), Err(FrontendError::EmptyCatalog));
    assert_eq!(SchemaSpec::from_catalog(repeated), Err(FrontendError::Ir { source, span: None }));
}
