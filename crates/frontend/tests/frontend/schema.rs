use sqlws_frontend::{
    DateOrder, FrontendError, SchemaSpec, SessionSettings, SessionTimeZone, TextCollation,
    UtcOffset, parse_schema_toml,
};
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnRef, ColumnType, IrError, LawName, NumericTypmod,
    SchemaName, SqlType, TableName, TableSchema,
};
use sqlws_laws::{FilterRefusal, LawError};

use crate::common::{ColumnSummary, col, parse_schema, rows, span_text};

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

/// Expands lines `[schema.]table(column type [not null], ...)` into `[[tables]]` entries, like
/// the compact syntax of `parse_schema`, for schemas that must reach `parse_schema_toml` as TOML.
fn tables(compact: &str) -> String {
    let column = |column: &str| {
        let (name, ty) = column.split_once(' ').expect("a column has a name and a type");
        match ty.strip_suffix(" not null") {
            Some(ty) => format!("{{ name = \"{name}\", type = \"{ty}\", nullable = false }}"),
            None => format!("{{ name = \"{name}\", type = \"{ty}\" }}"),
        }
    };
    let table = |line: &str| {
        let parts = line.strip_suffix(')').and_then(|line| line.split_once('('));
        let (name, columns) = parts.expect("a table line has columns in parentheses");
        let name = match name.rsplit_once('.') {
            Some((schema, name)) => format!("schema = \"{schema}\"\nname = \"{name}\""),
            None => format!("name = \"{name}\""),
        };
        let columns: Vec<String> = columns.split(", ").map(column).collect();
        format!("[[tables]]\n{name}\ncolumns = [{}]\n", columns.join(", "))
    };
    compact.lines().map(str::trim).filter(|line| !line.is_empty()).map(table).collect()
}

/// Appends an `[[axioms]]` entry per axiom, whose fields are separated by `; ` for newlines.
fn with_axioms(tables: &str, axioms: &[&str]) -> String {
    let entry = |axiom: &&str| format!("\n[[axioms]]\n{}\n", axiom.replace("; ", "\n"));
    tables.to_owned() + &axioms.iter().map(entry).collect::<String>()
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

/// The axiom labels with their tables, after checking that each label names its law.
fn axiom_labels(spec: &SchemaSpec) -> Vec<String> {
    let label = |claim: &sqlws_ir::Claim| {
        let text = &claim.label.text;
        assert_eq!(text.split('(').next(), Some(claim.label.law.as_str()), "{claim:?}");
        let on = claim.label.on.as_ref().expect("every axiom is attached to a table");
        format!("{text} on {on}")
    };
    spec.axioms().iter().map(label).collect()
}

/// Splits `text` into cases of two lines: the fields of an axiom, then its indented label.
fn axiom_cases(text: &str) -> Vec<[&str; 2]> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    lines.chunks(2).map(|case| case.try_into().expect("an axiom and its label")).collect()
}

fn assert_axiom_labels(tables: &str, axioms: &[[&str; 2]]) {
    let fields: Vec<&str> = axioms.iter().map(|[fields, _]| *fields).collect();
    let spec = parse_schema(&with_axioms(tables, &fields));
    let labels: Vec<&str> = axioms.iter().map(|[_, label]| *label).collect();
    assert_eq!(axiom_labels(&spec), labels);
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
    let spec = parse_schema(&with_axioms(&tables(OPAQUE_TABLES), &OPAQUE_AXIOMS));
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
    let unique = r#"kind = "unique"; table = "items"; columns = ["id"]"#;
    assert_axiom_labels(&items, &[[unique, "unique(public.items.id) on public.items"]]);
}

/// Schemas with an unknown key or a bad name, a fragment of the message, and the spanned text;
/// `; ` stands for a newline in a schema.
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
fn rejects_zero_bounds_empty_catalogs_and_duplicate_names_without_spans() {
    use FrontendError::{DuplicateTableName, EmptyCatalog, InvalidBound};
    let users = table("users", "id", "int");
    let zero_bound = InvalidBound { max_bound: 0, span: None };
    let duplicate_id = IrError::DuplicateColumnName(ColumnName::new("id"));
    let duplicate_public = |name: &str| DuplicateTableName(TableName::public(name));
    let cases = [
        ("max_bound = 0".to_owned(), zero_bound.clone()),
        (format!("max_bound = 0\n{users}"), zero_bound),
        (String::new(), EmptyCatalog),
        ("tables = []".to_owned(), EmptyCatalog),
        (tables("users(id int)\nusers(other text)"), duplicate_public("users")),
        (tables("users(id int, id text)"), FrontendError::Ir { source: duplicate_id, span: None }),
        (tables("orders(id int)\npublic.orders(id int)"), duplicate_public("orders")),
        (
            tables("billing.orders(id int)\nbilling.orders(id text)"),
            DuplicateTableName(TableName::qualified("billing", "orders")),
        ),
    ];
    for (input, expected) in cases {
        let err = schema_err(&input);
        assert_eq!(err.span(), None, "{input}");
        assert_eq!(err, expected, "{input}");
    }
}

#[test]
fn rejects_axioms_on_unknown_tables_or_columns_and_mismatched_types_without_spans() {
    use IrError::{
        DuplicateColumnName, EmptyUniqueColumns, ForeignKeyTypeMismatch, UnknownColumn,
        UnknownTable,
    };
    use SqlType::{Int, Opaque, Text};
    let on_users = |axiom| with_axioms(&table("users", "id", "int"), &[axiom]);
    let foreign_key = r#"kind = "foreign_key"; child_table = "orders"; child_column = "user_id"; parent_table = "users"; parent_column = "id""#;
    let text_child = with_axioms(&tables("users(id int)\norders(user_id text)"), &[foreign_key]);
    let text_sessions = tables(&OPAQUE_TABLES.replace("account_id opaque", "account_id text"));
    let missing_column =
        ColumnRef::qualified(TableName::public("users"), ColumnName::new("missing"));
    let cases = [
        (
            on_users(r#"kind = "not_null"; table = "missing"; column = "id""#),
            UnknownTable(TableName::public("missing").qualifier()),
        ),
        (
            on_users(r#"kind = "not_null"; table = "users"; column = "missing""#),
            UnknownColumn(missing_column),
        ),
        (text_child, ForeignKeyTypeMismatch { child: Text, parent: Int }),
        (
            with_axioms(&text_sessions, &OPAQUE_AXIOMS),
            ForeignKeyTypeMismatch { child: Text, parent: Opaque },
        ),
        (on_users(r#"kind = "unique"; table = "users"; columns = []"#), EmptyUniqueColumns),
        (
            on_users(r#"kind = "unique"; table = "users"; columns = ["id", "id"]"#),
            DuplicateColumnName(ColumnName::new("id")),
        ),
    ];
    for (input, source) in cases {
        let expected = Err(FrontendError::Ir { source, span: None });
        assert_eq!(parse_schema_toml(&input), expected, "{input}");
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

/// Session settings refused with a fragment of the message at the spanned text.
const SESSION_ERRORS: &str = r#"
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
fn session_rejects_invalid_values_and_unknown_keys_with_spans() {
    for [settings, fragment, spanned] in rows(SESSION_ERRORS) {
        assert_toml_error(&with_session(settings), fragment, spanned);
    }
    let prices = table("prices", "open_time", "timestamptz");
    assert_toml_error(&format!("session = 1\n{prices}"), "invalid type", "1");
}

const CROSS_SCHEMA_TABLES: &str = "
analytics.int_binance_token_prices(token text not null, open_time timestamptz not null)
public.orders(order_id int not null)
billing.invoices(id int not null, order_id int not null)
";

const CROSS_SCHEMA_AXIOMS: [&str; 3] = [
    r#"kind = "unique"; schema = "analytics"; table = "int_binance_token_prices"; columns = ["token", "open_time"]"#,
    r#"kind = "not_null"; schema = "billing"; table = "invoices"; column = "id""#,
    r#"kind = "foreign_key"; child_schema = "billing"; child_table = "invoices"; child_column = "order_id"; parent_schema = "public"; parent_table = "orders"; parent_column = "order_id""#,
];

#[test]
fn parses_explicit_schemas_and_cross_schema_axioms_defaulting_an_omitted_parent_schema() {
    let explicit = with_axioms(&tables(CROSS_SCHEMA_TABLES), &CROSS_SCHEMA_AXIOMS);
    let omitted_parent_schema = explicit.replace("parent_schema = \"public\"\n", "");
    assert_ne!(omitted_parent_schema, explicit);
    for input in [&explicit, &omitted_parent_schema] {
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
    let input = tables("orders(id int)\nbilling.orders(invoice_id text)");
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

/// Malformed axioms on `users(id int)` and the exact message, spanning the `[[axioms]]` header;
/// `; ` stands for a newline between the fields of an axiom.
const AXIOM_MESSAGES: &str = r#"
table = "users"; columns = ["id"] | missing field `kind`
kind = 1; table = "users" | invalid type for `kind`: expected a string
kind = "uniq"; table = "users" | unknown variant `uniq`, expected one of `unique`, `not_null`, `preserves_sum`, `preserves_count`, `foreign_key`, `no_overlap`, `at_most_once`, `at_least_once`, `finite`
kind = "preserves_sum"; table = "users" | unknown field `table`, expected one of `input_table`, `input_schema`, `input_column`, `output_column`, `by`, `filtered`, `output_table`, `output_schema`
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
fn rejects_malformed_axioms_with_exact_messages_spanning_the_axiom_header() {
    let users = table("users", "id", "int");
    for [axiom, message] in rows(AXIOM_MESSAGES) {
        let input = with_axioms(&users, &[axiom]);
        assert_eq!(toml_error(&input), (message.to_owned(), "[[axioms]]"), "{axiom}");
    }
}

/// Tables hosting the law axioms.
const LAW_TABLES: &str = "
orders(block_hash text, amount int)
out(total int)
transactions(block_hash text, token text, interval int)
blocks(hash text, token text, interval int, tx_count int, total numeric)
candles(token text, interval int, open_time timestamptz, close_time timestamptz, open_date date, close_at timestamp)
analytics.candles(token text, interval int, open_time int, close_time numeric)
readings(price numeric(10,2), total numeric, units int)
";

/// Law axioms over [`LAW_TABLES`]: each line of fields (`; ` stands for a newline) is followed by
/// the indented label of the axiom.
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
"#;

#[test]
fn law_axioms_bind_with_their_labels() {
    assert_axiom_labels(&tables(LAW_TABLES), &axiom_cases(LAW_AXIOMS));
}

#[test]
fn law_axioms_on_mistyped_or_repeated_columns_are_refused() {
    let law_tables = tables(LAW_TABLES);
    let refused = |axiom: &str, display| law_error(&with_axioms(&law_tables, &[axiom]), display);
    let keys = r#"kind = "preserves_count"; input_table = "transactions"; output_table = "blocks"; by = [["block_hash", "interval"]]"#;
    let source =
        refused(keys, "`preserves_count`: key `block_hash` is TEXT, but `interval` is INT");
    assert!(matches!(source, LawError::KeyTypeMismatch { .. }), "{source:?}");
    let candles = |fields: &str| format!(r#"kind = "no_overlap"; table = "candles"; {fields}"#);
    let source = refused(
        &candles(r#"start = "token"; end = "close_time""#),
        "`no_overlap`: `token` is TEXT, which has no ordering",
    );
    assert!(matches!(source, LawError::NotOrderable { .. }), "{source:?}");
    let source = refused(
        &candles(r#"start = "open_date"; end = "close_at""#),
        "`no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP",
    );
    assert!(matches!(source, LawError::BoundTypeMismatch { .. }), "{source:?}");
    let finite = r#"kind = "finite"; table = "readings"; column = "units""#;
    let source = refused(finite, "`finite`: `units` is INT, but the law needs NUMERIC");
    assert!(matches!(source, LawError::NotNumeric { .. }), "{source:?}");

    let by = candles(r#"start = "open_time"; end = "close_time"; by = ["token", "token"]"#);
    let err = schema_err(&with_axioms(&law_tables, &[&by]));
    assert_eq!(err.to_string(), "duplicate column name `token`");
    let FrontendError::Ir { source, .. } = err else { panic!("expected Ir, got {err:?}") };
    assert_eq!(source, IrError::DuplicateColumnName(ColumnName::new("token")));
}

#[test]
fn filtered_totals_and_bounded_axioms_are_refused() {
    let counted = r#"input_table = "transactions"; output_table = "blocks""#;
    let summed = r#"input_table = "orders"; input_column = "amount"; output_table = "out"; output_column = "total""#;
    let laws = [
        ("preserves_count", counted),
        ("preserves_sum", summed),
        ("at_most_once", counted),
        ("at_least_once", counted),
    ];
    for (law, fields) in laws {
        let axiom = format!("kind = \"{law}\"; {fields}; filtered = true");
        let display = format!("`{law}`: `filtered = true` cannot be used in an axiom");
        let expected =
            LawError::FilteredRefused { law: LawName::new(law), reason: FilterRefusal::InAxiom };
        assert_eq!(law_error(&with_axioms(&tables(LAW_TABLES), &[&axiom]), &display), expected);
    }
}
