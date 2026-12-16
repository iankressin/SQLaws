use sqlws_frontend::{
    DateOrder, FrontendError, SchemaSpec, SessionSettings, SessionTimeZone, TextCollation,
    UtcOffset, parse_schema_toml,
};
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnRef, ColumnType, IrError, LawName, NumericTypmod,
    SchemaName, SqlType, TableName, TableSchema,
};
use sqlws_laws::{FilterRefusal, LawError};

use crate::common::{ColumnSummary, col, parse_schema, span_text};

fn table(name: &str, column: &str, ty: &str) -> String {
    format!(
        "[[tables]]\nname = \"{name}\"\ncolumns = [{{ name = \"{column}\", type = \"{ty}\" }}]\n"
    )
}

fn schema_table(schema: &str, name: &str, column: &str, ty: &str) -> String {
    format!(
        "[[tables]]\nschema = \"{schema}\"\nname = \"{name}\"\n\
         columns = [{{ name = \"{column}\", type = \"{ty}\" }}]\n"
    )
}

fn with_axioms(tables: &str, axioms: &[&str]) -> String {
    axioms.iter().fold(tables.to_owned(), |toml, axiom| format!("{toml}\n[[axioms]]\n{axiom}\n"))
}

fn with_session(settings: &str) -> String {
    format!("[session]\n{settings}\n{}", table("prices", "open_time", "timestamptz"))
}

fn catalog(tables: &[(TableName, &[ColumnSummary])]) -> Catalog {
    let schema = |columns: &[ColumnSummary]| TableSchema {
        columns: columns.iter().map(|&(name, ty, nullable)| col(name, ty, nullable)).collect(),
    };
    Catalog {
        tables: tables.iter().map(|(name, columns)| (name.clone(), schema(columns))).collect(),
    }
}

fn table_names(spec: &SchemaSpec) -> Vec<TableName> {
    spec.catalog().tables.keys().cloned().collect()
}

fn axiom_labels(spec: &SchemaSpec) -> Vec<String> {
    let label = |claim: &sqlws_ir::Claim| {
        let on = claim.label.on.as_ref().expect("every axiom is attached to a table");
        format!("{} on {on}", claim.label.text)
    };
    spec.axioms().iter().map(label).collect()
}

fn assert_axiom_labels<S: AsRef<str>>(tables: &str, axioms: &[(S, S)]) -> SchemaSpec {
    let fields: Vec<&str> = axioms.iter().map(|(fields, _)| fields.as_ref()).collect();
    let spec = parse_schema(&with_axioms(tables, &fields));
    let labels: Vec<&str> = axioms.iter().map(|(_, label)| label.as_ref()).collect();
    assert_eq!(axiom_labels(&spec), labels);
    spec
}

fn schema_err(input: &str) -> FrontendError {
    parse_schema_toml(input).expect_err("the schema should be rejected")
}

fn toml_error(input: &str) -> (String, &str) {
    let err = schema_err(input);
    let FrontendError::TomlParse { message, .. } = &err else {
        panic!("expected FrontendError::TomlParse, got {err:?}");
    };
    (message.clone(), span_text(input, &err))
}

fn assert_toml_error(input: &str, fragment: &str, spanned: &str) {
    let (message, actual_spanned) = toml_error(input);
    assert!(message.contains(fragment), "expected `{fragment}` in `{message}`");
    assert_eq!(actual_spanned, spanned, "span of `{message}`");
}

fn law_error(input: &str, display: &str) -> LawError {
    let err = schema_err(input);
    assert_eq!(err.to_string(), display);
    let FrontendError::Law { source, span: None } = err else {
        panic!("expected an unspanned FrontendError::Law, got {err:?}");
    };
    source
}

const MULTI_TABLE_SCHEMA_TOML: &str = r#"
max_bound = 5

[[tables]]
name = "users"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "email", type = "text", nullable = false },
  { name = "active", type = "bool", nullable = true },
]

[[tables]]
name = "orders"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "user_id", type = "int", nullable = false },
  { name = "note", type = "text" },
  { name = "placed_on", type = "date", nullable = false },
  { name = "placed_at", type = "timestamp" },
  { name = "settled_at", type = "timestamptz" },
]

[[axioms]]
kind = "unique"
table = "users"
columns = ["email"]
nulls_distinct = true

[[axioms]]
kind = "not_null"
table = "users"
column = "id"

[[axioms]]
kind = "foreign_key"
child_table = "orders"
child_column = "user_id"
parent_table = "users"
parent_column = "id"
"#;

#[test]
fn parses_valid_multi_table_schema_with_all_types_and_axioms_regardless_of_search_path() {
    use SqlType::{Bool, Date, Int, Text, Timestamp, TimestampTz};
    let users: &[ColumnSummary] =
        &[("id", Int, false), ("email", Text, false), ("active", Bool, true)];
    let orders: &[ColumnSummary] = &[
        ("id", Int, false),
        ("user_id", Int, false),
        ("note", Text, true),
        ("placed_on", Date, false),
        ("placed_at", Timestamp, true),
        ("settled_at", TimestampTz, true),
    ];
    let expected_catalog =
        catalog(&[(TableName::public("users"), users), (TableName::public("orders"), orders)]);
    let search_path =
        format!("{MULTI_TABLE_SCHEMA_TOML}\n[session]\nsearch_path = [\"analytics\"]\n");
    assert_eq!(parse_schema(&search_path).session().search_path, [SchemaName::new("analytics")]);
    for input in [MULTI_TABLE_SCHEMA_TOML, &search_path] {
        let spec = parse_schema(input);
        assert_eq!(spec.catalog(), &expected_catalog);
        assert_eq!(spec.default_max_bound().get(), 5);
        assert_eq!(
            axiom_labels(&spec),
            [
                "unique(public.users.email, nulls_distinct = true) on public.users",
                "not_null(public.users.id) on public.users",
                "foreign_key(public.orders.user_id -> public.users.id) on public.orders",
            ]
        );
    }
}

const SUPPORTED_TYPES: &str =
    "`int`, `bool`, `text`, `date`, `timestamp`, `timestamptz`, `numeric`, `opaque`";

#[test]
fn rejects_unknown_column_types_listing_every_supported_type() {
    let misspelled = ["timestamp_tz", "opaque(10)", "OPAQUE", "opaque ", "uuid"];
    let misspelled_numeric =
        ["NUMERIC", "decimal", "numeric (10,2)", "numeric(10,2) ", "numeric10"];
    for ty in misspelled.into_iter().chain(misspelled_numeric) {
        let message = format!("unknown variant `{ty}`, expected one of {SUPPORTED_TYPES}");
        assert_toml_error(&table("items", "price", ty), &message, &format!("\"{ty}\""));
    }
}

const OPAQUE_SCHEMA_TOML: &str = r#"
[[tables]]
name = "accounts"
columns = [
  { name = "id", type = "opaque", nullable = false },
  { name = "tags", type = "opaque" },
]

[[tables]]
name = "sessions"
columns = [{ name = "account_id", type = "opaque" }]

[[axioms]]
kind = "unique"
table = "accounts"
columns = ["id"]

[[axioms]]
kind = "not_null"
table = "accounts"
column = "tags"

[[axioms]]
kind = "foreign_key"
child_table = "sessions"
child_column = "account_id"
parent_table = "accounts"
parent_column = "id"
"#;

#[test]
fn parses_opaque_columns_with_unique_not_null_and_foreign_key_axioms() {
    use SqlType::Opaque;
    let spec = parse_schema(OPAQUE_SCHEMA_TOML);
    let expected = catalog(&[
        (TableName::public("accounts"), &[("id", Opaque, false), ("tags", Opaque, true)]),
        (TableName::public("sessions"), &[("account_id", Opaque, true)]),
    ]);
    assert_eq!(spec.catalog(), &expected);
    assert_eq!(spec.axioms().len(), 3);
}

#[test]
fn parses_numeric_columns_with_and_without_typmods() {
    let typmod = |precision, scale| Some(NumericTypmod::new(precision, scale).expect("valid"));
    let cases = [
        ("numeric", None),
        ("numeric(10)", typmod(10, 0)),
        ("numeric(10,2)", typmod(10, 2)),
        ("numeric(3,5)", typmod(3, 5)),
        ("numeric(2,-3)", typmod(2, -3)),
        ("numeric( 10 , 2 )", typmod(10, 2)),
        ("numeric(\\t7,\\n-1 )", typmod(7, -1)),
        ("numeric(1000,1000)", typmod(1000, 1000)),
        ("numeric(1,-1000)", typmod(1, -1000)),
    ];
    for (ty, numeric_typmod) in cases {
        let spec = parse_schema(&table("items", "price", ty));
        let items = spec.catalog().table(&TableName::public("items")).expect("items table");
        let expected = ColumnDef {
            ty: ColumnType::numeric(numeric_typmod),
            ..col("price", SqlType::Numeric, true)
        };
        assert_eq!(items.columns, [expected], "`{ty}`");
    }
}

const TYPMOD_SYNTAX: &str = "expected \"numeric(p)\" or \"numeric(p,s)\"";

const INVALID_TYPMODS: &[(&str, &str)] = &[
    ("numeric(0)", "NUMERIC precision 0 must be between 1 and 1000"),
    ("numeric(1001,2)", "NUMERIC precision 1001 must be between 1 and 1000"),
    ("numeric(5,1001)", "NUMERIC scale 1001 must be between -1000 and 1000"),
    ("numeric(5,-1001)", "NUMERIC scale -1001 must be between -1000 and 1000"),
    ("numeric(x)", TYPMOD_SYNTAX),
    ("numeric()", TYPMOD_SYNTAX),
    ("numeric(5,)", TYPMOD_SYNTAX),
    ("numeric(-5,2)", TYPMOD_SYNTAX),
    ("numeric(+5,2)", TYPMOD_SYNTAX),
    ("numeric(5,2,1)", TYPMOD_SYNTAX),
    ("numeric(5.5)", TYPMOD_SYNTAX),
];

#[test]
fn rejects_invalid_numeric_typmods_with_postgres_messages_and_spans() {
    for (ty, reason) in INVALID_TYPMODS {
        let message = format!("invalid type \"{ty}\": {reason}");
        assert_toml_error(&table("items", "price", ty), &message, &format!("\"{ty}\""));
    }
}

#[test]
fn applies_schema_column_and_axiom_defaults() {
    let items = table("items", "id", "int");
    let minimal = parse_schema(&items);
    assert_eq!(minimal.default_max_bound().get(), 3);
    assert!(minimal.axioms().is_empty());
    let expected = catalog(&[(TableName::public("items"), &[("id", SqlType::Int, true)])]);
    assert_eq!(minimal.catalog(), &expected);

    let unique = "kind = \"unique\"\ntable = \"items\"\ncolumns = [\"id\"]";
    assert_axiom_labels(&items, &[(unique, "unique(public.items.id) on public.items")]);
}

#[test]
fn rejects_unknown_keys_and_empty_or_nul_names_at_every_nesting_level_with_spans() {
    let users = table("users", "id", "int");
    let not_null = "kind = \"not_null\"\ntable = \"users\"\ncolumn = \"id\"";
    let cases = [
        (format!("unexpected_key = true\n{users}"), "unexpected_key", "unexpected_key"),
        (format!("{users}\n[[laws]]\nkind = \"not_null\"\ncolumn = \"id\"\n"), "laws", "laws"),
        (
            "[[tables]]\nname = \"users\"\nextra_table_key = 1\n\
             columns = [{ name = \"id\", type = \"int\" }]"
                .to_owned(),
            "extra_table_key",
            "extra_table_key",
        ),
        (
            "[[tables]]\nname = \"users\"\n\
             columns = [{ name = \"id\", type = \"int\", extra_col_key = true }]"
                .to_owned(),
            "extra_col_key",
            "extra_col_key",
        ),
        (
            with_axioms(&users, &[&format!("{not_null}\nextra_axiom_key = true")]),
            "extra_axiom_key",
            "[[axioms]]",
        ),
        (schema_table("", "orders", "id", "int"), "schema name cannot be empty", "\"\""),
        (table("", "id", "int"), "table name cannot be empty", "\"\""),
        (
            schema_table("pub\\u0000lic", "orders", "id", "int"),
            "schema name cannot contain a NUL byte",
            "\"pub\\u0000lic\"",
        ),
        (
            table("ord\\u0000ers", "id", "int"),
            "table name cannot contain a NUL byte",
            "\"ord\\u0000ers\"",
        ),
        (table("orders", "", "int"), "column name cannot be empty", "\"\""),
        (
            table("orders", "id\\u0000x", "int"),
            "column name cannot contain a NUL byte",
            "\"id\\u0000x\"",
        ),
    ];
    for (input, fragment, spanned) in cases {
        assert_toml_error(&input, fragment, spanned);
    }
}

#[test]
fn rejects_zero_bounds_empty_catalogs_and_duplicate_names_without_spans() {
    use FrontendError::{DuplicateTableName, EmptyCatalog, InvalidBound};
    let users = table("users", "id", "int");
    let zero_bound = InvalidBound { max_bound: 0, span: None };
    let duplicate_id = FrontendError::Ir {
        source: IrError::DuplicateColumnName(ColumnName::new("id")),
        span: None,
    };
    let cases = [
        ("max_bound = 0".to_owned(), zero_bound.clone()),
        (format!("max_bound = 0\n{users}"), zero_bound),
        (String::new(), EmptyCatalog),
        ("tables = []".to_owned(), EmptyCatalog),
        (
            users.clone() + &table("users", "other", "text"),
            DuplicateTableName(TableName::public("users")),
        ),
        (
            "[[tables]]\nname = \"users\"\n\
             columns = [{ name = \"id\", type = \"int\" }, { name = \"id\", type = \"text\" }]"
                .to_owned(),
            duplicate_id,
        ),
        (
            table("orders", "id", "int") + &schema_table("public", "orders", "id", "int"),
            DuplicateTableName(TableName::public("orders")),
        ),
        (
            schema_table("billing", "orders", "id", "int")
                + &schema_table("billing", "orders", "id", "text"),
            DuplicateTableName(TableName::qualified("billing", "orders")),
        ),
    ];
    for (input, expected) in cases {
        let err = schema_err(&input);
        assert_eq!(err.span(), None, "{input}");
        assert_eq!(err, expected, "{input}");
    }
}

const FOREIGN_KEY_ORDERS_TO_USERS: &str = "kind = \"foreign_key\"\nchild_table = \"orders\"\n\
     child_column = \"user_id\"\nparent_table = \"users\"\nparent_column = \"id\"";

#[test]
fn rejects_axioms_on_unknown_tables_or_columns_and_mismatched_types_without_spans() {
    use IrError::{
        DuplicateColumnName, EmptyUniqueColumns, ForeignKeyTypeMismatch, UnknownColumn,
        UnknownTable,
    };
    use SqlType::{Int, Opaque, Text};
    let users = table("users", "id", "int");
    let on_users = |axiom| with_axioms(&users, &[axiom]);
    let text_child = users.clone() + &table("orders", "user_id", "text");
    let opaque_parent_text_child = OPAQUE_SCHEMA_TOML.replace(
        "columns = [{ name = \"account_id\", type = \"opaque\" }]",
        "columns = [{ name = \"account_id\", type = \"text\" }]",
    );
    let missing_column =
        ColumnRef::qualified(TableName::public("users"), ColumnName::new("missing"));
    let cases = [
        (
            on_users("kind = \"not_null\"\ntable = \"missing\"\ncolumn = \"id\""),
            UnknownTable(TableName::public("missing").qualifier()),
        ),
        (
            on_users("kind = \"not_null\"\ntable = \"users\"\ncolumn = \"missing\""),
            UnknownColumn(missing_column),
        ),
        (
            with_axioms(&text_child, &[FOREIGN_KEY_ORDERS_TO_USERS]),
            ForeignKeyTypeMismatch { child: Text, parent: Int },
        ),
        (opaque_parent_text_child, ForeignKeyTypeMismatch { child: Text, parent: Opaque }),
        (on_users("kind = \"unique\"\ntable = \"users\"\ncolumns = []"), EmptyUniqueColumns),
        (
            on_users("kind = \"unique\"\ntable = \"users\"\ncolumns = [\"id\", \"id\"]"),
            DuplicateColumnName(ColumnName::new("id")),
        ),
    ];
    for (input, source) in cases {
        assert_eq!(
            parse_schema_toml(&input),
            Err(FrontendError::Ir { source, span: None }),
            "{input}"
        );
    }
}

#[test]
fn session_settings_default_and_parse_zones_date_orders_search_paths_and_collation() {
    let defaults = SessionSettings::default();
    assert_eq!(defaults.time_zone, SessionTimeZone::Fixed(UtcOffset::UTC));
    assert_eq!(defaults.date_order, DateOrder::Mdy);
    assert_eq!(defaults.search_path, [SchemaName::public()]);
    let without_session = table("prices", "open_time", "timestamptz");
    assert_eq!(parse_schema(&without_session).session(), &defaults);

    let search_path = |schemas: &[&str]| SessionSettings {
        search_path: schemas.iter().map(|schema| SchemaName::new(*schema)).collect(),
        ..defaults.clone()
    };
    let cases = [
        ("", defaults.clone()),
        (
            "time_zone = \"utc\"\ndate_order = \"dmy\"",
            SessionSettings {
                time_zone: SessionTimeZone::Fixed(UtcOffset::UTC),
                date_order: DateOrder::Dmy,
                ..defaults.clone()
            },
        ),
        (
            "date_order = \" YMD \"",
            SessionSettings { date_order: DateOrder::Ymd, ..defaults.clone() },
        ),
        ("search_path = [\"analytics\", \"public\"]", search_path(&["analytics", "public"])),
        ("search_path = []", search_path(&[])),
        (
            "search_path = [\"missing\", \"MySchema\", \"public\", \"public\"]",
            search_path(&["missing", "MySchema", "public", "public"]),
        ),
        (
            "text_collation = \"builtin_c_utf8\"",
            SessionSettings { text_collation: TextCollation::BuiltinCUtf8, ..defaults.clone() },
        ),
    ];
    for (settings, expected) in cases {
        assert_eq!(parse_schema(&with_session(settings)).session(), &expected, "{settings}");
    }
    for zone in ["+05:30", "America/Sao_Paulo", "america/new_york", "Pacific/Apia"] {
        let time_zone =
            SessionTimeZone::from_setting(zone).expect("offsets and zone names resolve");
        let spec = parse_schema(&with_session(&format!("time_zone = \"{zone}\"")));
        assert_eq!(spec.session(), &SessionSettings { time_zone, ..defaults.clone() }, "{zone}");
    }
}

const SESSION_ERRORS: &[(&str, &str, &str)] = &[
    ("date_order = \"MYD\"", "invalid date_order \"MYD\"", "\"MYD\""),
    ("time_zone = \"  \"", "invalid time_zone", "\"  \""),
    ("time_zone = \"+25:00\"", "invalid time_zone \"+25:00\"", "\"+25:00\""),
    (
        "time_zone = \"Mars/Olympus_Mons\"",
        "invalid time_zone \"Mars/Olympus_Mons\": unknown time zone name; sqlws knows the zones of the IANA time zone database release",
        "\"Mars/Olympus_Mons\"",
    ),
    ("time_zone = 5", "invalid type", "5"),
    ("timezone = \"UTC\"", "unknown field `timezone`", "timezone"),
    ("search_path = [\"\"]", "search_path schema name cannot be empty", "[\"\"]"),
    (
        "search_path = [\"public\", \"a\\u0000b\"]",
        "search_path schema name cannot contain a NUL byte",
        "[\"public\", \"a\\u0000b\"]",
    ),
    (
        "search_path = [\"$user\", \"public\"]",
        "\"$user\" depends on the connected database role and cannot be resolved statically; list concrete schema names instead",
        "[\"$user\", \"public\"]",
    ),
    ("search_path = [1]", "invalid type", "1"),
    ("text_collation = \"C.UTF-8\"", "unknown variant `C.UTF-8`", "\"C.UTF-8\""),
    ("text_collation = \"en_US.UTF-8\"", "unknown variant `en_US.UTF-8`", "\"en_US.UTF-8\""),
    ("text_collation = \"icu\"", "unknown variant `icu`", "\"icu\""),
    ("text_collation = \"\"", "unknown variant ``, expected `builtin_c_utf8`", "\"\""),
];

#[test]
fn session_rejects_invalid_values_and_unknown_keys_with_spans() {
    for (settings, fragment, spanned) in SESSION_ERRORS {
        assert_toml_error(&with_session(settings), fragment, spanned);
    }
    let prices = table("prices", "open_time", "timestamptz");
    assert_toml_error(&format!("session = 1\n{prices}"), "invalid type", "1");
}

const CROSS_SCHEMA_TOML: &str = r#"
[[tables]]
schema = "analytics"
name = "int_binance_token_prices"
columns = [
  { name = "token", type = "text", nullable = false },
  { name = "open_time", type = "timestamptz", nullable = false },
]

[[tables]]
schema = "public"
name = "orders"
columns = [{ name = "order_id", type = "int", nullable = false }]

[[tables]]
schema = "billing"
name = "invoices"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "order_id", type = "int", nullable = false },
]

[[axioms]]
kind = "unique"
schema = "analytics"
table = "int_binance_token_prices"
columns = ["token", "open_time"]

[[axioms]]
kind = "not_null"
schema = "billing"
table = "invoices"
column = "id"

[[axioms]]
kind = "foreign_key"
child_schema = "billing"
child_table = "invoices"
child_column = "order_id"
parent_schema = "public"
parent_table = "orders"
parent_column = "order_id"
"#;

#[test]
fn parses_explicit_schemas_and_cross_schema_axioms_defaulting_an_omitted_parent_schema() {
    let omitted_parent_schema = CROSS_SCHEMA_TOML.replace("parent_schema = \"public\"\n", "");
    assert_ne!(omitted_parent_schema, CROSS_SCHEMA_TOML);
    for input in [CROSS_SCHEMA_TOML, &omitted_parent_schema] {
        let spec = parse_schema(input);
        let expected_tables = [
            TableName::qualified("analytics", "int_binance_token_prices"),
            TableName::qualified("billing", "invoices"),
            TableName::public("orders"),
        ];
        assert_eq!(table_names(&spec), expected_tables);
        assert_eq!(
            axiom_labels(&spec),
            [
                "unique(analytics.int_binance_token_prices.token, \
                 analytics.int_binance_token_prices.open_time) \
                 on analytics.int_binance_token_prices",
                "not_null(billing.invoices.id) on billing.invoices",
                "foreign_key(billing.invoices.order_id -> public.orders.order_id) on billing.invoices",
            ]
        );
    }
}

#[test]
fn same_bare_table_name_coexists_across_different_schemas() {
    let input =
        table("orders", "id", "int") + &schema_table("billing", "orders", "invoice_id", "text");
    let expected = catalog(&[
        (TableName::public("orders"), &[("id", SqlType::Int, true)]),
        (TableName::qualified("billing", "orders"), &[("invoice_id", SqlType::Text, true)]),
    ]);
    assert_eq!(parse_schema(&input).catalog(), &expected);
}

#[test]
fn preserves_dotted_and_mixed_case_raw_catalog_identifiers() {
    let input = [
        schema_table("public", "a.b", "x", "int"),
        schema_table("a", "b", "y", "text"),
        schema_table("MySchema", "Orders", "Id", "int"),
        schema_table("myschema", "orders", "id", "text"),
    ]
    .concat();
    let expected = [
        TableName::qualified("MySchema", "Orders"),
        TableName::qualified("a", "b"),
        TableName::qualified("myschema", "orders"),
        TableName::public("a.b"),
    ];
    assert_eq!(table_names(&parse_schema(&input)), expected);
}

const AXIOM_MESSAGES: &[(&str, &str)] = &[
    ("table = \"users\"\ncolumns = [\"id\"]", "missing field `kind`"),
    ("kind = 1\ntable = \"users\"", "invalid type for `kind`: expected a string"),
    (
        "kind = \"uniq\"\ntable = \"users\"",
        "unknown variant `uniq`, expected one of `unique`, `not_null`, `preserves_sum`, `preserves_count`, `foreign_key`, `no_overlap`, `at_most_once`, `at_least_once`, `finite`",
    ),
    (
        "kind = \"preserves_sum\"\ntable = \"users\"",
        "unknown field `table`, expected one of `input_table`, `input_schema`, `input_column`, `output_column`, `by`, `filtered`, `output_table`, `output_schema`",
    ),
    (
        "kind = \"unique\"\ntable = \"users\"\ncolumns = [\"id\"]\nsorted = true",
        "unknown field `sorted`, expected one of `columns`, `nulls_distinct`, `table`, `schema`",
    ),
    ("kind = \"unique\"\ntable = \"users\"", "missing field `columns`"),
    ("kind = \"not_null\"\ncolumn = \"id\"", "missing field `table`"),
    (
        "kind = \"not_null\"\ntable = 1\ncolumn = \"id\"",
        "invalid type for `table`: expected a string",
    ),
    (
        "kind = \"unique\"\ntable = \"users\"\ncolumns = \"id\"",
        "invalid type for `columns`: expected an array of strings",
    ),
    (
        "kind = \"unique\"\ntable = \"users\"\ncolumns = [\"id\"]\nnulls_distinct = 1",
        "invalid type for `nulls_distinct`: expected a boolean",
    ),
    (
        "kind = \"unique\"\nschema = \"\"\ntable = \"users\"\ncolumns = [\"id\"]",
        "schema name cannot be empty",
    ),
    ("kind = \"unique\"\ntable = \"\"\ncolumns = [\"id\"]", "table name cannot be empty"),
    ("kind = \"unique\"\ntable = \"users\"\ncolumns = [\"\"]", "column name cannot be empty"),
    (
        "kind = \"unique\"\ntable = \"users\"\ncolumns = [\"id\", \"c\\u0000x\"]",
        "column name cannot contain a NUL byte",
    ),
    (
        "kind = \"not_null\"\nschema = \"a\\u0000b\"\ntable = \"users\"\ncolumn = \"id\"",
        "schema name cannot contain a NUL byte",
    ),
    (
        "kind = \"not_null\"\ntable = \"a\\u0000b\"\ncolumn = \"id\"",
        "table name cannot contain a NUL byte",
    ),
    ("kind = \"not_null\"\ntable = \"users\"\ncolumn = \"\"", "column name cannot be empty"),
    (
        "kind = \"not_null\"\ntable = \"users\"\ncolumn = \"c\\u0000x\"",
        "column name cannot contain a NUL byte",
    ),
    (
        "kind = \"foreign_key\"\nchild_schema = \"\"\nchild_table = \"users\"\nchild_column = \"id\"\nparent_table = \"users\"\nparent_column = \"id\"",
        "schema name cannot be empty",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"id\"\nparent_schema = \"p\\u0000s\"\nparent_table = \"users\"\nparent_column = \"id\"",
        "schema name cannot contain a NUL byte",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"\"\nchild_column = \"id\"\nparent_table = \"users\"\nparent_column = \"id\"",
        "table name cannot be empty",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"id\"\nparent_table = \"p\\u0000t\"\nparent_column = \"id\"",
        "table name cannot contain a NUL byte",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"\"\nparent_table = \"users\"\nparent_column = \"id\"",
        "column name cannot be empty",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"c\\u0000k\"\nparent_table = \"users\"\nparent_column = \"id\"",
        "column name cannot contain a NUL byte",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"id\"\nparent_table = \"users\"\nparent_column = \"\"",
        "column name cannot be empty",
    ),
    (
        "kind = \"foreign_key\"\nchild_table = \"users\"\nchild_column = \"id\"\nparent_table = \"users\"\nparent_column = \"p\\u0000k\"",
        "column name cannot contain a NUL byte",
    ),
];

#[test]
fn rejects_malformed_axioms_with_exact_messages_spanning_the_axiom_header() {
    let users = table("users", "id", "int");
    for (axiom, expected_message) in AXIOM_MESSAGES {
        let input = with_axioms(&users, &[axiom]);
        assert_eq!(toml_error(&input), ((*expected_message).to_owned(), "[[axioms]]"), "{axiom}");
    }
}

fn totals_tables() -> String {
    [
        table("orders", "amount", "int"),
        table("out", "total", "int"),
        table("transactions", "status", "int"),
        table("blocks", "tx_count", "int"),
    ]
    .concat()
}

const TOTALS_AXIOMS: &[(&str, &str)] = &[
    (
        "kind = \"preserves_sum\"\ninput_table = \"orders\"\ninput_column = \"amount\"\noutput_table = \"out\"\noutput_column = \"total\"",
        "preserves_sum(public.orders.amount -> public.out.total) on public.out",
    ),
    (
        "kind = \"preserves_count\"\ninput_table = \"transactions\"\noutput_table = \"blocks\"",
        "preserves_count(public.transactions) on public.blocks",
    ),
    (
        "kind = \"preserves_count\"\ninput_table = \"transactions\"\noutput_table = \"blocks\"\noutput_column = \"tx_count\"",
        "preserves_count(public.transactions -> public.blocks.tx_count) on public.blocks",
    ),
];

const KEYED_TABLES_TOML: &str = r#"
[[tables]]
name = "orders"
columns = [
  { name = "block_hash", type = "text" },
  { name = "amount", type = "int" },
]

[[tables]]
name = "transactions"
columns = [
  { name = "block_hash", type = "text" },
  { name = "token", type = "text" },
  { name = "interval", type = "int" },
]

[[tables]]
name = "blocks"
columns = [
  { name = "hash", type = "text" },
  { name = "token", type = "text" },
  { name = "interval", type = "int" },
  { name = "tx_count", type = "int" },
  { name = "total", type = "numeric" },
]
"#;

const KEYED_AXIOMS: &[(&str, &str)] = &[
    (
        "kind = \"preserves_sum\"\ninput_table = \"orders\"\ninput_column = \"amount\"\noutput_table = \"blocks\"\noutput_column = \"total\"\nby = [[\"block_hash\", \"hash\"]]",
        "preserves_sum(public.orders.amount -> public.blocks.total, by = (block_hash -> hash)) on public.blocks",
    ),
    (
        "kind = \"preserves_count\"\ninput_table = \"transactions\"\noutput_table = \"blocks\"\noutput_column = \"tx_count\"\nby = [[\"block_hash\", \"hash\"]]",
        "preserves_count(public.transactions -> public.blocks.tx_count, by = (block_hash -> hash)) on public.blocks",
    ),
    (
        "kind = \"preserves_count\"\ninput_table = \"transactions\"\noutput_table = \"blocks\"\nby = [[\"token\", \"token\"], [\"interval\", \"interval\"]]",
        "preserves_count(public.transactions, by = (token, interval)) on public.blocks",
    ),
];

#[test]
fn totals_axioms_bind_and_refuse_by_keys_of_different_types() {
    assert_axiom_labels(&totals_tables(), TOTALS_AXIOMS);
    assert_axiom_labels(KEYED_TABLES_TOML, KEYED_AXIOMS);

    let mismatched_keys = "kind = \"preserves_count\"\ninput_table = \"transactions\"\n\
         output_table = \"blocks\"\nby = [[\"block_hash\", \"interval\"]]";
    let source = law_error(
        &with_axioms(KEYED_TABLES_TOML, &[mismatched_keys]),
        "`preserves_count`: key `block_hash` is TEXT, but `interval` is INT",
    );
    assert!(matches!(source, LawError::KeyTypeMismatch { .. }), "{source:?}");
}

#[test]
fn filtered_totals_and_bounded_axioms_are_refused() {
    let counted = "input_table = \"transactions\"\noutput_table = \"blocks\"";
    let summed = "input_table = \"orders\"\ninput_column = \"amount\"\n\
         output_table = \"out\"\noutput_column = \"total\"";
    let laws = [
        ("preserves_count", counted),
        ("preserves_sum", summed),
        ("at_most_once", counted),
        ("at_least_once", counted),
    ];
    for (law, fields) in laws {
        let axiom = format!("kind = \"{law}\"\n{fields}\nfiltered = true");
        let display = format!("`{law}`: `filtered = true` cannot be used in an axiom");
        let expected =
            LawError::FilteredRefused { law: LawName::new(law), reason: FilterRefusal::InAxiom };
        assert_eq!(law_error(&with_axioms(&totals_tables(), &[&axiom]), &display), expected);
    }
}

const CANDLES_TABLES_TOML: &str = r#"
[[tables]]
name = "candles"
columns = [
  { name = "token", type = "text" },
  { name = "interval", type = "int" },
  { name = "open_time", type = "timestamptz" },
  { name = "close_time", type = "timestamptz" },
  { name = "open_date", type = "date" },
  { name = "close_at", type = "timestamp" },
]

[[tables]]
schema = "analytics"
name = "candles"
columns = [
  { name = "token", type = "text" },
  { name = "interval", type = "int" },
  { name = "open_time", type = "int" },
  { name = "close_time", type = "numeric" },
]
"#;

const NO_OVERLAP_AXIOMS: &[(&str, &str)] = &[
    (
        "kind = \"no_overlap\"\ntable = \"candles\"\nstart = \"open_time\"\nend = \"close_time\"",
        "no_overlap(public.candles.open_time, public.candles.close_time) on public.candles",
    ),
    (
        "kind = \"no_overlap\"\ntable = \"candles\"\nstart = \"open_time\"\nend = \"close_time\"\nby = []",
        "no_overlap(public.candles.open_time, public.candles.close_time) on public.candles",
    ),
    (
        "kind = \"no_overlap\"\ntable = \"candles\"\nstart = \"open_time\"\nend = \"close_time\"\nby = [\"token\"]",
        "no_overlap(public.candles.open_time, public.candles.close_time, by = token) on public.candles",
    ),
    (
        "kind = \"no_overlap\"\nschema = \"analytics\"\ntable = \"candles\"\nstart = \"open_time\"\nend = \"close_time\"\nby = [\"token\", \"interval\"]",
        "no_overlap(analytics.candles.open_time, analytics.candles.close_time, by = (token, interval)) on analytics.candles",
    ),
];

#[test]
fn no_overlap_axioms_bind_and_reject_bad_bounds() {
    assert_axiom_labels(CANDLES_TABLES_TOML, NO_OVERLAP_AXIOMS);

    let candles = |fields: &str| {
        let axiom = format!("kind = \"no_overlap\"\ntable = \"candles\"\n{fields}");
        with_axioms(CANDLES_TABLES_TOML, &[&axiom])
    };
    let source = law_error(
        &candles("start = \"token\"\nend = \"close_time\""),
        "`no_overlap`: `token` is TEXT, which has no ordering",
    );
    assert!(matches!(source, LawError::NotOrderable { .. }), "{source:?}");
    let source = law_error(
        &candles("start = \"open_date\"\nend = \"close_at\""),
        "`no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP",
    );
    assert!(matches!(source, LawError::BoundTypeMismatch { .. }), "{source:?}");
    let err = schema_err(&candles(
        "start = \"open_time\"\nend = \"close_time\"\nby = [\"token\", \"token\"]",
    ));
    assert_eq!(err.to_string(), "duplicate column name `token`");
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::DuplicateColumnName(ColumnName::new("token")));
}

const BOUNDED_AXIOMS: &[(&str, &str)] = &[
    ("input_table = \"transactions\"\noutput_table = \"blocks\"", "(public.transactions)"),
    (
        "input_table = \"transactions\"\noutput_table = \"blocks\"\noutput_column = \"tx_count\"",
        "(public.transactions -> public.blocks.tx_count)",
    ),
    (
        "input_table = \"transactions\"\noutput_table = \"blocks\"\noutput_column = \"total\"\nby = [[\"block_hash\", \"hash\"]]",
        "(public.transactions -> public.blocks.total, by = (block_hash -> hash))",
    ),
];

#[test]
fn at_most_once_and_at_least_once_axioms_bind() {
    for law in ["at_most_once", "at_least_once"] {
        let axioms: Vec<(String, String)> = BOUNDED_AXIOMS
            .iter()
            .map(|(fields, arguments)| {
                (
                    format!("kind = \"{law}\"\n{fields}"),
                    format!("{law}{arguments} on public.blocks"),
                )
            })
            .collect();
        let spec = assert_axiom_labels(KEYED_TABLES_TOML, &axioms);
        assert!(spec.axioms().iter().all(|claim| claim.label.law == LawName::new(law)));
    }
}

const READINGS_TOML: &str = r#"
[[tables]]
name = "readings"
columns = [
  { name = "price", type = "numeric(10,2)" },
  { name = "total", type = "numeric" },
  { name = "units", type = "int" },
]
"#;

#[test]
fn finite_axioms_load_on_numeric_columns_only() {
    let finite =
        |column: &str| format!("kind = \"finite\"\ntable = \"readings\"\ncolumn = \"{column}\"");
    for column in ["price", "total"] {
        let label = format!("finite(public.readings.{column}) on public.readings");
        assert_axiom_labels(READINGS_TOML, &[(finite(column), label)]);
    }
    let source = law_error(
        &with_axioms(READINGS_TOML, &[&finite("units")]),
        "`finite`: `units` is INT, but the law needs NUMERIC",
    );
    assert!(matches!(source, LawError::NotNumeric { .. }), "{source:?}");
}
