use sqlws_frontend::{
    DateOrder, Dialect, FrontendError, SchemaSpec, SessionSettings, SessionTimeZone, TextCollation,
    UtcOffset, parse_schema_toml,
};
use sqlws_ir::{
    Catalog, ColumnType, IrError, NumericTypmod, SchemaName, SqlType, TableName, TableSchema,
};

use crate::common::{
    ColumnSummary, cases, col, described_ir_error, ir_source, parse_schema, rows, schema_toml,
    span_text,
};

fn table(name: &str, column: &str, ty: &str) -> String {
    format!(
        "[[tables]]\nname = \"{name}\"\ncolumns = [{{ name = \"{column}\", type = \"{ty}\" }}]\n"
    )
}

fn with_axioms(tables: &str, axioms: &[&str]) -> String {
    let entry = |axiom: &&str| format!("\n[[axioms]]\n{}\n", axiom.replace("; ", "\n"));
    tables.to_owned() + &axioms.iter().map(entry).collect::<String>()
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

fn assert_axiom_labels(tables: &str, axioms: &[[&str; 2]]) -> SchemaSpec {
    let fields: Vec<&str> = axioms.iter().map(|[fields, _]| *fields).collect();
    let spec = parse_schema(&with_axioms(tables, &fields));
    let label = |claim: &sqlws_ir::Claim| {
        let text = &claim.label.text;
        assert_eq!(text.split('(').next(), Some(claim.label.law.as_str()), "{claim:?}");
        let on = claim.label.on.as_ref().expect("every axiom is attached to a table");
        format!("{text} on {on}")
    };
    let labels: Vec<String> = spec.axioms().iter().map(label).collect();
    let expected: Vec<&str> = axioms.iter().map(|[_, label]| *label).collect();
    assert_eq!(labels, expected);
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

const MULTI_TABLE_SCHEMA_TOML: &str = r#"
max_bound = 5

[[tables]]
name = "users"
columns = [
  { name = "id", type = "int", nullable = false },
  { name = "email", type = "text", nullable = false },
  { name = "active", type = "bool", nullable = true },
]
"#;

const MULTI_TABLE_ORDERS: &str = "orders(id int not null, user_id int not null, note text, \
    placed_on date not null, placed_at timestamp, settled_at timestamptz)";

const MULTI_TABLE_AXIOMS: &str = r#"
kind = "unique"; table = "users"; columns = ["email"]; nulls_distinct = true
  unique(public.users.email, nulls_distinct = true) on public.users
kind = "not_null"; table = "users"; column = "id"
  not_null(public.users.id) on public.users
kind = "foreign_key"; child_table = "orders"; child_column = "user_id"; parent_table = "users"; parent_column = "id"
  foreign_key(public.orders.user_id -> public.users.id) on public.orders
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
    let schema = MULTI_TABLE_SCHEMA_TOML.to_owned() + &schema_toml(MULTI_TABLE_ORDERS);
    let search_path = format!("{schema}\n[session]\nsearch_path = [\"analytics\"]\n");
    for tables in [&schema, &search_path] {
        let spec = assert_axiom_labels(tables, &cases(MULTI_TABLE_AXIOMS));
        assert_eq!(spec.catalog(), &expected_catalog);
        assert_eq!(spec.default_max_bound().get(), 5);
    }
    assert_eq!(parse_schema(&search_path).session().search_path, [SchemaName::new("analytics")]);
}

const SUPPORTED_TYPES: &str =
    "`int`, `bool`, `text`, `date`, `timestamp`, `timestamptz`, `numeric`, `opaque`";

const OPAQUE_TABLES: &str =
    "accounts(id opaque not null, tags opaque)\nsessions(account_id opaque)";

const OPAQUE_AXIOMS: [&str; 3] = [
    r#"kind = "unique"; table = "accounts"; columns = ["id"]"#,
    r#"kind = "not_null"; table = "accounts"; column = "tags""#,
    r#"kind = "foreign_key"; child_table = "sessions"; child_column = "account_id"; parent_table = "accounts"; parent_column = "id""#,
];

#[test]
fn parses_opaque_columns_with_unique_not_null_and_foreign_key_axioms() {
    use SqlType::Opaque;
    let spec = parse_schema(&with_axioms(&schema_toml(OPAQUE_TABLES), &OPAQUE_AXIOMS));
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
        let mut expected = col("price", SqlType::Numeric, true);
        expected.ty = ColumnType::numeric(numeric_typmod);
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
fn rejects_unknown_types_listing_every_supported_type_and_invalid_typmods_with_postgres_messages() {
    let misspelled = ["timestamp_tz", "opaque(10)", "OPAQUE", "opaque ", "uuid"];
    let misspelled_numeric =
        ["NUMERIC", "decimal", "numeric (10,2)", "numeric(10,2) ", "numeric10"];
    for ty in misspelled.into_iter().chain(misspelled_numeric) {
        let message = format!("unknown variant `{ty}`, expected one of {SUPPORTED_TYPES}");
        assert_toml_error(&table("items", "price", ty), &message, &format!("\"{ty}\""));
    }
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
    let unique = r#"kind = "unique"; table = "items"; columns = ["id"]"#;
    assert_axiom_labels(&items, &[[unique, "unique(public.items.id) on public.items"]]);
}

#[test]
fn explicit_and_omitted_postgres_build_the_same_catalog_session_and_axioms() {
    let tables = schema_toml("Users(Id int, Amount numeric(10,2))\norders(user_id int)");
    let input = with_axioms(
        &tables,
        &[
            "kind = 'unique'; table = 'Users'; columns = ['Id']",
            "kind = 'foreign_key'; child_table = 'orders'; child_column = 'user_id'; parent_table = 'Users'; parent_column = 'Id'",
        ],
    );
    let without_session = parse_schema(&input);
    assert_eq!(without_session.dialect(), Dialect::default());
    assert_eq!(without_session.dialect().name(), "postgres");
    assert_eq!(parse_schema(&format!("{input}\n[session]\ndialect = 'postgres'")), without_session);
    for settings in ["search_path = []", "search_path = ['billing']\ndate_order = 'DMY'"] {
        let omitted = format!("{input}\n[session]\n{settings}");
        let explicit = format!("{omitted}\ndialect = 'postgres'");
        let schema = parse_schema(&omitted);
        assert_eq!(parse_schema(&explicit), schema);
        assert_eq!(schema.catalog(), without_session.catalog());
        assert_eq!(schema.axioms(), without_session.axioms());
    }
}

#[test]
fn search_path_sessions_reject_catalog_and_schema_settings() {
    for dialect in ["", "dialect = 'postgres'"] {
        for key in ["catalog", "schema"] {
            let input =
                format!("[session]\n{dialect}\n{key} = 'sales'\n{}", table("t", "id", "int"));
            assert_toml_error(&input, &format!("[session].{key}"), "[session]");
        }
    }
}

const KEY_AND_NAME_ERRORS: &str = r#"
unexpected_key = true; [[tables]]; name = "users"; columns = [{ name = "id", type = "int" }] | unexpected_key | unexpected_key
[[tables]]; name = "users"; columns = [{ name = "id", type = "int" }]; [[laws]]; kind = "not_null"; column = "id" | laws | laws
[[tables]]; name = "users"; extra_table_key = 1; columns = [{ name = "id", type = "int" }] | extra_table_key | extra_table_key
[[tables]]; name = "users"; columns = [{ name = "id", type = "int", extra_col_key = true }] | extra_col_key | extra_col_key
[[tables]]; name = "users"; columns = [{ name = "id", type = "int" }]; [[axioms]]; kind = "not_null"; table = "users"; column = "id"; extra_axiom_key = true | extra_axiom_key | [[axioms]]
[[tables]]; schema = ""; name = "orders"; columns = [{ name = "id", type = "int" }] | schema name cannot be empty | ""
[[tables]]; name = ""; columns = [{ name = "id", type = "int" }] | table name cannot be empty | ""
[[tables]]; schema = "pub\u0000lic"; name = "orders"; columns = [{ name = "id", type = "int" }] | schema name cannot contain a NUL byte | "pub\u0000lic"
[[tables]]; name = "ord\u0000ers"; columns = [{ name = "id", type = "int" }] | table name cannot contain a NUL byte | "ord\u0000ers"
[[tables]]; name = "orders"; columns = [{ name = "", type = "int" }] | column name cannot be empty | ""
[[tables]]; name = "orders"; columns = [{ name = "id\u0000x", type = "int" }] | column name cannot contain a NUL byte | "id\u0000x"
"#;

#[test]
fn rejects_unknown_keys_and_empty_or_nul_names_at_every_nesting_level_with_spans() {
    for [schema, fragment, spanned] in rows(KEY_AND_NAME_ERRORS) {
        assert_toml_error(&schema.replace("; ", "\n"), fragment, spanned);
    }
}

#[test]
fn rejects_zero_bounds_empty_catalogs_duplicate_names_and_unresolvable_axioms_without_spans() {
    use FrontendError::{DuplicateTableName, EmptyCatalog, InvalidBound};
    use IrError::{EmptyUniqueColumns, ForeignKeyTypeMismatch};
    use SqlType::{Int, Opaque, Text};
    let users = table("users", "id", "int");
    let on_users = |axiom| with_axioms(&users, &[axiom]);
    let ir = |source| FrontendError::Ir { source, span: None };
    let described = |description| ir(described_ir_error(description));
    let zero_bound = InvalidBound { max_bound: 0, span: None };
    let duplicate_id = || described("duplicate column id");
    let duplicate_public = |name: &str| DuplicateTableName(TableName::public(name));
    let foreign_key = r#"kind = "foreign_key"; child_table = "orders"; child_column = "user_id"; parent_table = "users"; parent_column = "id""#;
    let text_child =
        with_axioms(&schema_toml("users(id int)\norders(user_id text)"), &[foreign_key]);
    let text_sessions = schema_toml(&OPAQUE_TABLES.replace("account_id opaque", "account_id text"));
    let missing_table = described("unknown table public.missing");
    let missing_column = described("unknown column public.users.missing");
    let cases = [
        ("max_bound = 0".to_owned(), zero_bound.clone()),
        (format!("max_bound = 0\n{users}"), zero_bound),
        (String::new(), EmptyCatalog),
        ("tables = []".to_owned(), EmptyCatalog),
        (schema_toml("users(id int)\nusers(other text)"), duplicate_public("users")),
        (schema_toml("users(id int, id text)"), duplicate_id()),
        (schema_toml("orders(id int)\npublic.orders(id int)"), duplicate_public("orders")),
        (
            schema_toml("billing.orders(id int)\nbilling.orders(id text)"),
            DuplicateTableName(TableName::qualified("billing", "orders")),
        ),
        (on_users(r#"kind = "not_null"; table = "missing"; column = "id""#), missing_table),
        (on_users(r#"kind = "not_null"; table = "users"; column = "missing""#), missing_column),
        (text_child, ir(ForeignKeyTypeMismatch { child: Text, parent: Int })),
        (
            with_axioms(&text_sessions, &OPAQUE_AXIOMS),
            ir(ForeignKeyTypeMismatch { child: Text, parent: Opaque }),
        ),
        (on_users(r#"kind = "unique"; table = "users"; columns = []"#), ir(EmptyUniqueColumns)),
        (on_users(r#"kind = "unique"; table = "users"; columns = ["id", "id"]"#), duplicate_id()),
    ];
    for (input, expected) in cases {
        let err = schema_err(&input);
        assert_eq!(err.span(), None, "{input}");
        assert_eq!(err, expected, "{input}");
    }
}

const SESSION_ERRORS: &str = r#"
dialect = "unknown" | unknown | "unknown"
dialect = 1 | invalid type | 1
catalog = "" | catalog name cannot be empty | ""
schema = "a\u0000b" | schema name cannot contain a NUL byte | "a\u0000b"
date_order = "MYD" | invalid date_order "MYD" | "MYD"
time_zone = "  " | invalid time_zone | "  "
time_zone = "+25:00" | invalid time_zone "+25:00" | "+25:00"
time_zone = "Mars/Olympus_Mons" | invalid time_zone "Mars/Olympus_Mons": unknown time zone name; sqlws knows the zones of the IANA time zone database release | "Mars/Olympus_Mons"
time_zone = 5 | invalid type | 5
timezone = "UTC" | unknown field `timezone` | timezone
search_path = [""] | search_path schema name cannot be empty | [""]
search_path = ["public", "a\u0000b"] | search_path schema name cannot contain a NUL byte | ["public", "a\u0000b"]
search_path = ["$user", "public"] | "$user" depends on the connected database role and cannot be resolved statically; list concrete schema names instead | ["$user", "public"]
search_path = [1] | invalid type | 1
text_collation = "C.UTF-8" | unknown variant `C.UTF-8` | "C.UTF-8"
text_collation = "en_US.UTF-8" | unknown variant `en_US.UTF-8` | "en_US.UTF-8"
text_collation = "icu" | unknown variant `icu` | "icu"
text_collation = "" | unknown variant ``, expected `builtin_c_utf8` | ""
"#;

#[test]
fn session_settings_default_parse_zones_date_orders_search_paths_and_collation_or_are_refused() {
    let defaults = SessionSettings::default();
    assert_eq!(defaults.time_zone, SessionTimeZone::Fixed(UtcOffset::UTC));
    assert_eq!(defaults.date_order, DateOrder::Mdy);
    assert_eq!(defaults.search_path, [SchemaName::public()]);
    let without_session = table("prices", "open_time", "timestamptz");
    let with_session = |settings: &str| format!("[session]\n{settings}\n{without_session}");
    assert_eq!(parse_schema(&without_session).session(), &defaults);

    let search_path = |schemas: &[&str]| SessionSettings {
        search_path: schemas.iter().map(|schema| SchemaName::new(*schema)).collect(),
        ..defaults.clone()
    };
    let mixed = ["missing", "MySchema", "public", "public"];
    let date_order = |date_order| SessionSettings { date_order, ..defaults.clone() };
    let c_utf8 =
        SessionSettings { text_collation: TextCollation::BuiltinCUtf8, ..defaults.clone() };
    let cases = [
        ("", defaults.clone()),
        ("time_zone = \"utc\"\ndate_order = \"dmy\"", date_order(DateOrder::Dmy)),
        ("date_order = \" YMD \"", date_order(DateOrder::Ymd)),
        ("search_path = [\"analytics\", \"public\"]", search_path(&["analytics", "public"])),
        ("search_path = []", search_path(&[])),
        (r#"search_path = ["missing", "MySchema", "public", "public"]"#, search_path(&mixed)),
        ("text_collation = \"builtin_c_utf8\"", c_utf8),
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

    for [settings, fragment, spanned] in rows(SESSION_ERRORS) {
        assert_toml_error(&with_session(settings), fragment, spanned);
    }
    assert_toml_error(&format!("session = 1\n{without_session}"), "invalid type", "1");
}

const CROSS_SCHEMA_TABLES: &str = "
analytics.int_binance_token_prices(token text not null, open_time timestamptz not null)
public.orders(order_id int not null)
billing.invoices(id int not null, order_id int not null)
";

const CROSS_SCHEMA_AXIOMS: &str = r#"
kind = "unique"; schema = "analytics"; table = "int_binance_token_prices"; columns = ["token", "open_time"]
  unique(analytics.int_binance_token_prices.token, analytics.int_binance_token_prices.open_time) on analytics.int_binance_token_prices
kind = "not_null"; schema = "billing"; table = "invoices"; column = "id"
  not_null(billing.invoices.id) on billing.invoices
kind = "foreign_key"; child_schema = "billing"; child_table = "invoices"; child_column = "order_id"; parent_schema = "public"; parent_table = "orders"; parent_column = "order_id"
  foreign_key(billing.invoices.order_id -> public.orders.order_id) on billing.invoices
"#;

#[test]
fn parses_explicit_schemas_and_cross_schema_axioms_defaulting_an_omitted_parent_schema() {
    let omitted_parent_schema = CROSS_SCHEMA_AXIOMS.replace("parent_schema = \"public\"; ", "");
    assert_ne!(omitted_parent_schema, CROSS_SCHEMA_AXIOMS);
    for axioms in [CROSS_SCHEMA_AXIOMS, &omitted_parent_schema] {
        let spec = assert_axiom_labels(&schema_toml(CROSS_SCHEMA_TABLES), &cases(axioms));
        let expected_tables = [
            TableName::qualified("analytics", "int_binance_token_prices"),
            TableName::qualified("billing", "invoices"),
            TableName::public("orders"),
        ];
        assert_eq!(table_names(&spec), expected_tables);
    }
}

#[test]
fn same_bare_table_names_coexist_across_schemas_and_keep_dotted_and_mixed_case_raw_names() {
    let input = schema_toml("orders(id int)\nbilling.orders(invoice_id text)");
    let expected = catalog(&[
        (TableName::public("orders"), &[("id", SqlType::Int, true)]),
        (TableName::qualified("billing", "orders"), &[("invoice_id", SqlType::Text, true)]),
    ]);
    assert_eq!(parse_schema(&input).catalog(), &expected);

    let dotted_name = "[[tables]]\nschema = \"public\"\nname = \"a.b\"\n\
                       columns = [{ name = \"x\", type = \"int\" }]\n";
    let input = dotted_name.to_owned()
        + &schema_toml("a.b(y text)\nMySchema.Orders(Id int)\nmyschema.orders(id text)");
    let expected = [
        TableName::qualified("MySchema", "Orders"),
        TableName::qualified("a", "b"),
        TableName::qualified("myschema", "orders"),
        TableName::public("a.b"),
    ];
    assert_eq!(table_names(&parse_schema(&input)), expected);
}

const AXIOM_MESSAGES: &str = r#"
table = "users"; columns = ["id"] | missing field `kind`
kind = 1; table = "users" | invalid type for `kind`: expected a string
kind = "uniq"; table = "users" | unknown variant `uniq`, expected one of `unique`, `not_null`, `preserves_sum`, `preserves_count`, `foreign_key`, `no_overlap`, `at_most_once`, `at_least_once`, `finite`
kind = "preserves_sum"; table = "users" | unknown field `table`, expected one of `input_table`, `input_schema`, `input_column`, `more_inputs`, `output_column`, `by`, `filtered`, `output_table`, `output_schema`
kind = "preserves_sum"; more_inputs = "web" | invalid type for `more_inputs`: expected an array of tables
kind = "preserves_sum"; more_inputs = [{ table = "web" }] | missing field `column`
kind = "preserves_count"; more_inputs = [{ table = "web", column = "id" }] | unknown field `column`, expected `table` or `schema`
kind = "unique"; table = "users"; columns = ["id"]; sorted = true | unknown field `sorted`, expected one of `columns`, `nulls_distinct`, `table`, `schema`
kind = "unique"; table = "users" | missing field `columns`
kind = "not_null"; column = "id" | missing field `table`
kind = "not_null"; table = 1; column = "id" | invalid type for `table`: expected a string
kind = "unique"; table = "users"; columns = "id" | invalid type for `columns`: expected an array of strings
kind = "unique"; table = "users"; columns = ["id"]; nulls_distinct = 1 | invalid type for `nulls_distinct`: expected a boolean
kind = "unique"; schema = ""; table = "users"; columns = ["id"] | schema name cannot be empty
kind = "unique"; table = ""; columns = ["id"] | table name cannot be empty
kind = "unique"; table = "users"; columns = [""] | column name cannot be empty
kind = "unique"; table = "users"; columns = ["id", "c\u0000x"] | column name cannot contain a NUL byte
kind = "not_null"; schema = "a\u0000b"; table = "users"; column = "id" | schema name cannot contain a NUL byte
kind = "not_null"; table = "a\u0000b"; column = "id" | table name cannot contain a NUL byte
kind = "not_null"; table = "users"; column = "" | column name cannot be empty
kind = "not_null"; table = "users"; column = "c\u0000x" | column name cannot contain a NUL byte
kind = "foreign_key"; child_schema = ""; child_table = "users"; child_column = "id"; parent_table = "users"; parent_column = "id" | schema name cannot be empty
kind = "foreign_key"; child_table = "users"; child_column = "id"; parent_schema = "p\u0000s"; parent_table = "users"; parent_column = "id" | schema name cannot contain a NUL byte
kind = "foreign_key"; child_table = ""; child_column = "id"; parent_table = "users"; parent_column = "id" | table name cannot be empty
kind = "foreign_key"; child_table = "users"; child_column = "id"; parent_table = "p\u0000t"; parent_column = "id" | table name cannot contain a NUL byte
kind = "foreign_key"; child_table = "users"; child_column = ""; parent_table = "users"; parent_column = "id" | column name cannot be empty
kind = "foreign_key"; child_table = "users"; child_column = "c\u0000k"; parent_table = "users"; parent_column = "id" | column name cannot contain a NUL byte
kind = "foreign_key"; child_table = "users"; child_column = "id"; parent_table = "users"; parent_column = "" | column name cannot be empty
kind = "foreign_key"; child_table = "users"; child_column = "id"; parent_table = "users"; parent_column = "p\u0000k" | column name cannot contain a NUL byte
"#;

#[test]
fn rejects_malformed_axioms_with_exact_messages_spanning_the_axiom_header_or_value() {
    let users = table("users", "id", "int");
    for [axiom, message] in rows(AXIOM_MESSAGES) {
        let input = with_axioms(&users, &[axiom]);
        assert_eq!(toml_error(&input), (message.to_owned(), "[[axioms]]"), "{axiom}");
    }
    let sequence = format!("axioms = [[\"unique\", \"t\"]]\n{users}");
    let message = "invalid type: sequence, expected an axiom table".to_owned();
    assert_eq!(toml_error(&sequence), (message, "[\"unique\", \"t\"]"));
}

const LAW_TABLES: &str = "
orders(block_hash text, amount int)
out(total int)
transactions(block_hash text, token text, interval int)
blocks(hash text, token text, interval int, tx_count int, total numeric)
candles(token text, interval int, open_time timestamptz, close_time timestamptz, open_date date, close_at timestamp)
analytics.candles(token text, interval int, open_time int, close_time numeric)
readings(price numeric(10,2), total numeric, units int)
";

const LAW_AXIOMS: &str = r#"
kind = "preserves_sum"; input_table = "orders"; input_column = "amount"; output_table = "out"; output_column = "total"
  preserves_sum(public.orders.amount -> public.out.total) on public.out
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"
  preserves_count(public.transactions) on public.blocks
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; output_column = "tx_count"
  preserves_count(public.transactions -> public.blocks.tx_count) on public.blocks
kind = "preserves_sum"; input_table = "orders"; input_column = "amount"; output_table = "blocks"; output_column = "total"; by = [["block_hash", "hash"]]
  preserves_sum(public.orders.amount -> public.blocks.total, by = (block_hash -> hash)) on public.blocks
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; output_column = "tx_count"; by = [["block_hash", "hash"]]
  preserves_count(public.transactions -> public.blocks.tx_count, by = (block_hash -> hash)) on public.blocks
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; by = [["token", "token"], ["interval", "interval"]]
  preserves_count(public.transactions, by = (token, interval)) on public.blocks
kind = "no_overlap"; table = "candles"; start = "open_time"; end = "close_time"
  no_overlap(public.candles.open_time, public.candles.close_time) on public.candles
kind = "no_overlap"; table = "candles"; start = "open_time"; end = "close_time"; by = []
  no_overlap(public.candles.open_time, public.candles.close_time) on public.candles
kind = "no_overlap"; table = "candles"; start = "open_time"; end = "close_time"; by = ["token"]
  no_overlap(public.candles.open_time, public.candles.close_time, by = token) on public.candles
kind = "no_overlap"; schema = "analytics"; table = "candles"; start = "open_time"; end = "close_time"; by = ["token", "interval"]
  no_overlap(analytics.candles.open_time, analytics.candles.close_time, by = (token, interval)) on analytics.candles
kind = "at_most_once"; input_table = "transactions"; output_table = "blocks"
  at_most_once(public.transactions) on public.blocks
kind = "at_most_once"; input_table = "transactions"; output_table = "blocks"; output_column = "tx_count"
  at_most_once(public.transactions -> public.blocks.tx_count) on public.blocks
kind = "at_most_once"; input_table = "transactions"; output_table = "blocks"; output_column = "total"; by = [["block_hash", "hash"]]
  at_most_once(public.transactions -> public.blocks.total, by = (block_hash -> hash)) on public.blocks
kind = "at_least_once"; input_table = "transactions"; output_table = "blocks"
  at_least_once(public.transactions) on public.blocks
kind = "at_least_once"; input_table = "transactions"; output_table = "blocks"; output_column = "tx_count"
  at_least_once(public.transactions -> public.blocks.tx_count) on public.blocks
kind = "at_least_once"; input_table = "transactions"; output_table = "blocks"; output_column = "total"; by = [["block_hash", "hash"]]
  at_least_once(public.transactions -> public.blocks.total, by = (block_hash -> hash)) on public.blocks
kind = "finite"; table = "readings"; column = "price"
  finite(public.readings.price) on public.readings
kind = "finite"; table = "readings"; column = "total"
  finite(public.readings.total) on public.readings
kind = "finite"; table = "readings"; column = "units"
  finite(public.readings.units) on public.readings
"#;

#[test]
fn law_axioms_bind_with_their_labels() {
    assert_axiom_labels(&schema_toml(LAW_TABLES), &cases(LAW_AXIOMS));
}

const REFUSED_LAW_AXIOMS: &str = r#"
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; by = [["block_hash", "interval"]]
  `preserves_count`: key `block_hash` is TEXT, but `interval` is INT
kind = "no_overlap"; table = "candles"; start = "token"; end = "close_time"
  `no_overlap`: `token` is TEXT, which has no ordering
kind = "no_overlap"; table = "candles"; start = "open_date"; end = "close_at"
  `no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP
kind = "finite"; table = "blocks"; column = "hash"
  `finite`: `hash` is TEXT, but the law needs INT or NUMERIC
kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; filtered = true
  `preserves_count`: `filtered = true` cannot be used in an axiom
kind = "preserves_sum"; input_table = "orders"; input_column = "amount"; output_table = "out"; output_column = "total"; filtered = true
  `preserves_sum`: `filtered = true` cannot be used in an axiom
kind = "at_most_once"; input_table = "transactions"; output_table = "blocks"; filtered = true
  `at_most_once`: `filtered = true` cannot be used in an axiom
kind = "at_least_once"; input_table = "transactions"; output_table = "blocks"; filtered = true
  `at_least_once`: `filtered = true` cannot be used in an axiom
kind = "preserves_sum"; input_table = "orders"; input_column = "amount"; more_inputs = [{ table = "blocks", column = "tx_count" }]; output_table = "out"; output_column = "total"
  `preserves_sum`: an axiom takes one input. Join inputs with `+` only in a query law
kind = "preserves_count"; input_table = "transactions"; more_inputs = [{ table = "orders" }]; output_table = "blocks"
  `preserves_count`: an axiom takes one input. Join inputs with `+` only in a query law
kind = "at_most_once"; input_table = "transactions"; more_inputs = [{ schema = "analytics", table = "candles" }]; output_table = "blocks"
  `at_most_once`: an axiom takes one input. Join inputs with `+` only in a query law
kind = "at_least_once"; input_table = "transactions"; more_inputs = [{ table = "orders" }]; output_table = "blocks"
  `at_least_once`: an axiom takes one input. Join inputs with `+` only in a query law
"#;

#[test]
fn law_axioms_on_mistyped_or_repeated_columns_or_with_filtered_or_added_totals_are_refused() {
    let law_tables = schema_toml(LAW_TABLES);
    for [axiom, message] in cases(REFUSED_LAW_AXIOMS) {
        let err = schema_err(&with_axioms(&law_tables, &[axiom]));
        assert_eq!(err.to_string(), message);
        assert!(matches!(err, FrontendError::Law { span: None, .. }), "{err:?}");
    }

    let by = r#"kind = "no_overlap"; table = "candles"; start = "open_time"; end = "close_time"; by = ["token", "token"]"#;
    let err = schema_err(&with_axioms(&law_tables, &[by]));
    assert_eq!(err.to_string(), "duplicate column name `token`");
    assert_eq!(ir_source(&err), &described_ir_error("duplicate column token"));
}
