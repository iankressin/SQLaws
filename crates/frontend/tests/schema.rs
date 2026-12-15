#![cfg(test)]

use std::collections::BTreeMap;

use sqlws_frontend::{
    DateOrder, FrontendError, SchemaSpec, SessionSettings, SessionTimeZone, UtcOffset,
    parse_schema_toml,
};
use sqlws_ir::{
    Catalog, ColumnDef, ColumnName, ColumnRef, IrError, LawName, NumericTypmod, SchemaName,
    SqlType, TableName, TableSchema,
};
use sqlws_laws::{FilterRefusal, LawError};

fn col(name: &str, ty: SqlType, nullable: bool) -> ColumnDef {
    ColumnDef { name: ColumnName::new(name), ty, nullable, numeric_typmod: None }
}

fn table(name: &str, columns: Vec<ColumnDef>) -> (TableName, TableSchema) {
    (TableName::public(name), TableSchema { columns })
}

fn axiom_labels(spec: &SchemaSpec) -> Vec<(&str, Option<TableName>)> {
    spec.axioms().iter().map(|claim| (claim.label.text.as_str(), claim.label.on.clone())).collect()
}

fn assert_toml_parse_error_with_span(input: &str, expected_fragment: &str) {
    let err = parse_schema_toml(input).expect_err("invalid schema TOML should fail");
    let FrontendError::TomlParse { message, span } = err else {
        panic!("expected FrontendError::TomlParse, got {err:?}");
    };
    assert!(message.contains(expected_fragment), "expected `{expected_fragment}` in `{message}`");
    let text_span = span.expect("TOML error should include a byte span");
    assert!(text_span.len > 0);
    assert!(text_span.offset + text_span.len <= input.len());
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
fn parses_valid_multi_table_schema_with_all_types_and_axioms() {
    let actual =
        parse_schema_toml(MULTI_TABLE_SCHEMA_TOML).expect("valid multi-table schema should parse");
    let expected_catalog = Catalog {
        tables: BTreeMap::from([
            table(
                "users",
                vec![
                    col("id", SqlType::Int, false),
                    col("email", SqlType::Text, false),
                    col("active", SqlType::Bool, true),
                ],
            ),
            table(
                "orders",
                vec![
                    col("id", SqlType::Int, false),
                    col("user_id", SqlType::Int, false),
                    col("note", SqlType::Text, true),
                    col("placed_on", SqlType::Date, false),
                    col("placed_at", SqlType::Timestamp, true),
                    col("settled_at", SqlType::TimestampTz, true),
                ],
            ),
        ]),
    };
    let expected_axioms = vec![
        ("unique(public.users.email, nulls_distinct = true)", Some(TableName::public("users"))),
        ("not_null(public.users.id)", Some(TableName::public("users"))),
        (
            "foreign_key(public.orders.user_id -> public.users.id)",
            Some(TableName::public("orders")),
        ),
    ];

    assert_eq!(actual.catalog(), &expected_catalog);
    assert_eq!(axiom_labels(&actual), expected_axioms);
    assert_eq!(actual.default_max_bound().get(), 5);
}

#[test]
fn rejects_unknown_column_type_listing_every_supported_type() {
    let schema = r#"
[[tables]]
name = "items"
columns = [{ name = "at", type = "timestamp_tz" }]
"#;
    assert_toml_parse_error_with_span(
        schema,
        "unknown variant `timestamp_tz`, expected one of `int`, `bool`, `text`, `date`, `timestamp`, `timestamptz`, `numeric`, `opaque`",
    );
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
    let actual = parse_schema_toml(OPAQUE_SCHEMA_TOML).expect("opaque schema should parse");
    let expected_catalog = Catalog {
        tables: BTreeMap::from([
            table(
                "accounts",
                vec![col("id", SqlType::Opaque, false), col("tags", SqlType::Opaque, true)],
            ),
            table("sessions", vec![col("account_id", SqlType::Opaque, true)]),
        ]),
    };
    assert_eq!(actual.catalog(), &expected_catalog);
    assert_eq!(actual.axioms().len(), 3);
}

#[test]
fn rejects_opaque_with_modifiers_or_other_spellings_as_unknown_variants() {
    for ty in ["opaque(10)", "OPAQUE", "opaque ", "uuid"] {
        let input = numeric_column_schema(ty);
        let err = parse_schema_toml(&input).expect_err("unknown column type");
        let message = err.to_string();
        assert!(message.contains(&format!("unknown variant `{ty}`")), "{message}");
        assert!(message.contains("`numeric`, `opaque`"), "{message}");
        assert_eq!(span_text(&input, &err), format!("\"{ty}\""), "`{ty}`");
    }
}

#[test]
fn rejects_foreign_key_between_opaque_and_text_columns() {
    let input = OPAQUE_SCHEMA_TOML.replace(
        "columns = [{ name = \"account_id\", type = \"opaque\" }]",
        "columns = [{ name = \"account_id\", type = \"text\" }]",
    );
    assert_eq!(
        parse_schema_toml(&input),
        Err(FrontendError::Ir {
            source: IrError::ForeignKeyTypeMismatch {
                child: SqlType::Text,
                parent: SqlType::Opaque,
            },
            span: None,
        })
    );
}

fn numeric_column_schema(ty: &str) -> String {
    format!("[[tables]]\nname = \"items\"\ncolumns = [{{ name = \"price\", type = \"{ty}\" }}]\n")
}

fn parsed_price_column(ty: &str) -> ColumnDef {
    let spec = parse_schema_toml(&numeric_column_schema(ty))
        .unwrap_or_else(|err| panic!("`{ty}` should parse: {err:?}"));
    let table = spec.catalog().table(&TableName::public("items")).expect("items table");
    table.column(&ColumnName::new("price")).expect("price column").clone()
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
        let expected = ColumnDef {
            name: ColumnName::new("price"),
            ty: SqlType::Numeric,
            nullable: true,
            numeric_typmod,
        };
        assert_eq!(parsed_price_column(ty), expected, "`{ty}`");
    }
}

#[test]
fn rejects_invalid_numeric_typmods_with_postgres_messages_and_spans() {
    let cases = [
        ("numeric(0)", "NUMERIC precision 0 must be between 1 and 1000"),
        ("numeric(1001,2)", "NUMERIC precision 1001 must be between 1 and 1000"),
        ("numeric(5,1001)", "NUMERIC scale 1001 must be between -1000 and 1000"),
        ("numeric(5,-1001)", "NUMERIC scale -1001 must be between -1000 and 1000"),
        ("numeric(x)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric()", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric(5,)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric(-5,2)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric(+5,2)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric(5,2,1)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
        ("numeric(5.5)", "expected \"numeric(p)\" or \"numeric(p,s)\""),
    ];
    for (ty, fragment) in cases {
        let input = numeric_column_schema(ty);
        let err = parse_schema_toml(&input).expect_err("invalid numeric typmod");
        let FrontendError::TomlParse { message, .. } = &err else {
            panic!("expected TomlParse for `{ty}`, got {err:?}");
        };
        assert!(message.contains(&format!("invalid type \"{ty}\": ")), "`{ty}`: {message}");
        assert!(message.contains(fragment), "`{ty}`: {message}");
        assert_eq!(span_text(&input, &err), format!("\"{ty}\""), "`{ty}`");
    }
}

#[test]
fn rejects_misspelled_numeric_type_names_as_unknown_variants() {
    for ty in ["NUMERIC", "decimal", "numeric (10,2)", "numeric(10,2) ", "numeric10"] {
        let input = numeric_column_schema(ty);
        let err = parse_schema_toml(&input).expect_err("unknown column type");
        assert!(err.to_string().contains(&format!("unknown variant `{ty}`")), "{err}");
        assert_eq!(span_text(&input, &err), format!("\"{ty}\""), "`{ty}`");
    }
}

#[test]
fn applies_schema_column_and_axiom_defaults() {
    let minimal = r#"
[[tables]]
name = "items"
columns = [{ name = "id", type = "int" }]
"#;
    let minimal_spec = parse_schema_toml(minimal).expect("minimal schema should parse");
    assert_eq!(minimal_spec.default_max_bound().get(), 3);
    assert!(minimal_spec.axioms().is_empty());
    let items =
        minimal_spec.catalog().table(&TableName::public("items")).expect("items table exists");
    assert_eq!(items.columns, vec![col("id", SqlType::Int, true)]);

    let with_unique = r#"
[[tables]]
name = "items"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "unique"
table = "items"
columns = ["id"]
"#;
    let unique_spec = parse_schema_toml(with_unique).expect("unique axiom default should parse");
    assert_eq!(
        axiom_labels(&unique_spec),
        [("unique(public.items.id)", Some(TableName::public("items")))]
    );
}

#[test]
fn rejects_unknown_keys_at_all_nesting_levels_and_legacy_laws() {
    let top_level = r#"
unexpected_key = true

[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]
"#;
    assert_toml_parse_error_with_span(top_level, "unexpected_key");

    let legacy_laws = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[laws]]
kind = "not_null"
column = "id"
"#;
    assert_toml_parse_error_with_span(legacy_laws, "laws");

    let table_key = r#"
[[tables]]
name = "users"
extra_table_key = 1
columns = [{ name = "id", type = "int" }]
"#;
    assert_toml_parse_error_with_span(table_key, "extra_table_key");

    let column_key = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int", extra_col_key = true }]
"#;
    assert_toml_parse_error_with_span(column_key, "extra_col_key");

    let axiom_key = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "not_null"
table = "users"
column = "id"
extra_axiom_key = true
"#;
    assert_toml_parse_error_with_span(axiom_key, "extra_axiom_key");
}

#[test]
fn rejects_zero_max_bound_before_empty_catalog() {
    let empty_with_zero = "max_bound = 0";
    let err = parse_schema_toml(empty_with_zero).expect_err("max_bound = 0 should fail");
    assert_eq!(err, FrontendError::InvalidBound { max_bound: 0, span: None });
    assert_eq!(err.span(), None);

    let nonempty_with_zero = r#"
max_bound = 0

[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]
"#;
    assert_eq!(
        parse_schema_toml(nonempty_with_zero),
        Err(FrontendError::InvalidBound { max_bound: 0, span: None })
    );
}

#[test]
fn rejects_empty_tables() {
    assert_eq!(parse_schema_toml(""), Err(FrontendError::EmptyCatalog));
    assert_eq!(parse_schema_toml("tables = []"), Err(FrontendError::EmptyCatalog));
}

#[test]
fn rejects_duplicate_table_and_duplicate_column_names() {
    let dup_table = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[tables]]
name = "users"
columns = [{ name = "other", type = "text" }]
"#;
    assert_eq!(
        parse_schema_toml(dup_table),
        Err(FrontendError::DuplicateTableName(TableName::public("users")))
    );

    let dup_column = r#"
[[tables]]
name = "users"
columns = [
  { name = "id", type = "int" },
  { name = "id", type = "text" },
]
"#;
    assert_eq!(
        parse_schema_toml(dup_column),
        Err(FrontendError::Ir {
            source: IrError::DuplicateColumnName(ColumnName::new("id")),
            span: None,
        })
    );
}

#[test]
fn rejects_missing_axiom_table_and_column() {
    let missing_table = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "not_null"
table = "missing"
column = "id"
"#;
    assert_eq!(
        parse_schema_toml(missing_table),
        Err(FrontendError::Ir {
            source: IrError::UnknownTable(TableName::public("missing").qualifier()),
            span: None,
        })
    );

    let missing_column = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "not_null"
table = "users"
column = "missing"
"#;
    assert_eq!(
        parse_schema_toml(missing_column),
        Err(FrontendError::Ir {
            source: IrError::UnknownColumn(ColumnRef::qualified(
                TableName::public("users"),
                ColumnName::new("missing"),
            )),
            span: None,
        })
    );
}

#[test]
fn rejects_foreign_key_type_mismatch() {
    let input = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[tables]]
name = "orders"
columns = [{ name = "user_id", type = "text" }]

[[axioms]]
kind = "foreign_key"
child_table = "orders"
child_column = "user_id"
parent_table = "users"
parent_column = "id"
"#;
    assert_eq!(
        parse_schema_toml(input),
        Err(FrontendError::Ir {
            source: IrError::ForeignKeyTypeMismatch { child: SqlType::Text, parent: SqlType::Int },
            span: None,
        })
    );
}

#[test]
fn rejects_empty_and_duplicate_unique_axiom_columns() {
    let empty_cols = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "unique"
table = "users"
columns = []
"#;
    assert_eq!(
        parse_schema_toml(empty_cols),
        Err(FrontendError::Ir { source: IrError::EmptyUniqueColumns, span: None })
    );

    let dup_cols = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[axioms]]
kind = "unique"
table = "users"
columns = ["id", "id"]
"#;
    assert_eq!(
        parse_schema_toml(dup_cols),
        Err(FrontendError::Ir {
            source: IrError::DuplicateColumnName(ColumnName::new("id")),
            span: None,
        })
    );
}

#[test]
fn attaches_span_to_toml_errors_and_none_to_empty_catalog() {
    let input = r#"
[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[laws]]
kind = "not_null"
column = "id"
"#;
    let spanned_err = parse_schema_toml(input).expect_err("legacy laws should fail");
    let expected_span = spanned_err.span().expect("TOML error should have a span");
    assert_eq!(&input[expected_span.offset..expected_span.offset + expected_span.len], "laws");

    let unspanned_err = parse_schema_toml("").expect_err("empty schema should fail");
    assert_eq!(unspanned_err.span(), None);
}

const SESSION_TABLES_TOML: &str = r#"
[[tables]]
name = "prices"
columns = [{ name = "open_time", type = "timestamptz" }]
"#;

fn with_session(session: &str) -> String {
    format!("{session}\n{SESSION_TABLES_TOML}")
}

fn span_text(input: &str, err: &FrontendError) -> String {
    let span = err.span().expect("schema error should carry a span");
    input[span.offset..span.offset + span.len].to_owned()
}

#[test]
fn session_defaults_to_utc_and_mdy_when_absent_or_empty() {
    let absent = parse_schema_toml(SESSION_TABLES_TOML).expect("schema without [session]");
    assert_eq!(absent.session(), &SessionSettings::default());
    assert_eq!(absent.session().time_zone, SessionTimeZone::Fixed(UtcOffset::UTC));
    assert_eq!(absent.session().date_order, DateOrder::Mdy);

    let empty = parse_schema_toml(&with_session("[session]")).expect("empty [session]");
    assert_eq!(empty.session(), &SessionSettings::default());
}

#[test]
fn session_reads_time_zone_and_date_order_settings() {
    let input = with_session("[session]\ntime_zone = \"utc\"\ndate_order = \"dmy\"");
    let spec = parse_schema_toml(&input).expect("valid [session]");
    assert_eq!(
        spec.session(),
        &SessionSettings {
            time_zone: SessionTimeZone::Fixed(UtcOffset::UTC),
            date_order: DateOrder::Dmy,
            ..SessionSettings::default()
        }
    );

    for setting in ["+05:30", "America/Sao_Paulo", "america/new_york", "Pacific/Apia"] {
        let input = with_session(&format!("[session]\ntime_zone = \"{setting}\""));
        let spec = parse_schema_toml(&input).expect("offsets and bundled zone names resolve");
        assert_eq!(Some(spec.session().time_zone.clone()), SessionTimeZone::from_setting(setting));
        assert_eq!(spec.session().date_order, DateOrder::Mdy);
    }

    let input = with_session("[session]\ndate_order = \" YMD \"");
    let spec = parse_schema_toml(&input).expect("date_order is trimmed and case-insensitive");
    assert_eq!(spec.session().date_order, DateOrder::Ymd);
}

#[test]
fn session_rejects_invalid_values_with_spans() {
    let bad_order = with_session("[session]\ndate_order = \"MYD\"");
    let err = parse_schema_toml(&bad_order).expect_err("unknown date order");
    assert!(err.to_string().contains("invalid date_order \"MYD\""), "{err}");
    assert_eq!(span_text(&bad_order, &err), "\"MYD\"");

    let empty_zone = with_session("[session]\ntime_zone = \"  \"");
    let err = parse_schema_toml(&empty_zone).expect_err("empty time zone");
    assert!(err.to_string().contains("invalid time_zone"), "{err}");
    assert_eq!(span_text(&empty_zone, &err), "\"  \"");

    let bad_offset = with_session("[session]\ntime_zone = \"+25:00\"");
    let err = parse_schema_toml(&bad_offset).expect_err("offset beyond 15 hours");
    assert!(err.to_string().contains("invalid time_zone \"+25:00\""), "{err}");
    assert_eq!(span_text(&bad_offset, &err), "\"+25:00\"");

    let unknown_zone = with_session("[session]\ntime_zone = \"Mars/Olympus_Mons\"");
    let err = parse_schema_toml(&unknown_zone).expect_err("zone missing from the bundled tzdb");
    assert!(err.to_string().contains("invalid time_zone \"Mars/Olympus_Mons\""), "{err}");
    assert!(err.to_string().contains("IANA time zone database release"), "{err}");
    assert_eq!(span_text(&unknown_zone, &err), "\"Mars/Olympus_Mons\"");

    let numeric_zone = with_session("[session]\ntime_zone = 5");
    let err = parse_schema_toml(&numeric_zone).expect_err("non-string time zone");
    assert!(matches!(err, FrontendError::TomlParse { .. }), "{err:?}");
    assert_eq!(span_text(&numeric_zone, &err), "5");
}

#[test]
fn session_rejects_unknown_keys_with_spans() {
    let input = with_session("[session]\ntimezone = \"UTC\"");
    let err = parse_schema_toml(&input).expect_err("unknown [session] key");
    assert!(err.to_string().contains("unknown field `timezone`"), "{err}");
    assert_eq!(span_text(&input, &err), "timezone");

    assert_toml_parse_error_with_span(&with_session("session = 1"), "invalid type");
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
fn parses_explicit_schemas_and_cross_schema_axioms() {
    let spec =
        parse_schema_toml(CROSS_SCHEMA_TOML).expect("multi-schema catalog and axioms should parse");
    assert!(
        spec.catalog()
            .table(&TableName::qualified("analytics", "int_binance_token_prices"))
            .is_some()
    );
    assert!(spec.catalog().table(&TableName::public("orders")).is_some());
    assert!(spec.catalog().table(&TableName::qualified("billing", "invoices")).is_some());
    let prices = TableName::qualified("analytics", "int_binance_token_prices");
    let invoices = TableName::qualified("billing", "invoices");
    assert_eq!(
        axiom_labels(&spec),
        [
            (
                "unique(analytics.int_binance_token_prices.token, \
                 analytics.int_binance_token_prices.open_time)",
                Some(prices),
            ),
            ("not_null(billing.invoices.id)", Some(invoices.clone())),
            ("foreign_key(billing.invoices.order_id -> public.orders.order_id)", Some(invoices)),
        ]
    );
}

#[test]
fn foreign_key_omitted_child_or_parent_schema_defaults_to_public() {
    let input = r#"
[[tables]]
name = "orders"
columns = [{ name = "order_id", type = "int" }]

[[tables]]
schema = "billing"
name = "invoices"
columns = [{ name = "order_id", type = "int" }]

[[axioms]]
kind = "foreign_key"
child_schema = "billing"
child_table = "invoices"
child_column = "order_id"
parent_table = "orders"
parent_column = "order_id"
"#;
    let spec = parse_schema_toml(input).expect("omitted parent_schema defaults to public");
    assert_eq!(
        axiom_labels(&spec),
        [(
            "foreign_key(billing.invoices.order_id -> public.orders.order_id)",
            Some(TableName::qualified("billing", "invoices")),
        )]
    );
}

#[test]
fn same_bare_table_name_coexists_across_different_schemas() {
    let input = r#"
[[tables]]
name = "orders"
columns = [{ name = "id", type = "int" }]

[[tables]]
schema = "billing"
name = "orders"
columns = [{ name = "invoice_id", type = "text" }]
"#;
    let spec = parse_schema_toml(input).expect("distinct schemas may share bare table names");
    assert_eq!(spec.catalog().tables.len(), 2);
    assert_eq!(
        spec.catalog().table(&TableName::public("orders")).expect("public.orders").columns,
        vec![col("id", SqlType::Int, true)]
    );
    assert_eq!(
        spec.catalog()
            .table(&TableName::qualified("billing", "orders"))
            .expect("billing.orders")
            .columns,
        vec![col("invoice_id", SqlType::Text, true)]
    );
}

#[test]
fn rejects_duplicate_table_between_omitted_and_explicit_public_schema() {
    let implicit_and_explicit_public = r#"
[[tables]]
name = "orders"
columns = [{ name = "id", type = "int" }]

[[tables]]
schema = "public"
name = "orders"
columns = [{ name = "id", type = "int" }]
"#;
    assert_eq!(
        parse_schema_toml(implicit_and_explicit_public),
        Err(FrontendError::DuplicateTableName(TableName::public("orders")))
    );

    let explicit_non_public = r#"
[[tables]]
schema = "billing"
name = "orders"
columns = [{ name = "id", type = "int" }]

[[tables]]
schema = "billing"
name = "orders"
columns = [{ name = "id", type = "text" }]
"#;
    assert_eq!(
        parse_schema_toml(explicit_non_public),
        Err(FrontendError::DuplicateTableName(TableName::qualified("billing", "orders")))
    );
}

#[test]
fn preserves_dotted_and_mixed_case_raw_catalog_identifiers() {
    let input = r#"
[[tables]]
schema = "public"
name = "a.b"
columns = [{ name = "x", type = "int" }]

[[tables]]
schema = "a"
name = "b"
columns = [{ name = "y", type = "text" }]

[[tables]]
schema = "MySchema"
name = "Orders"
columns = [{ name = "Id", type = "int" }]

[[tables]]
schema = "myschema"
name = "orders"
columns = [{ name = "id", type = "text" }]
"#;
    let spec = parse_schema_toml(input).expect("dotted and mixed-case names are distinct");
    assert_eq!(spec.catalog().tables.len(), 4);
    assert!(spec.catalog().table(&TableName::public("a.b")).is_some());
    assert!(spec.catalog().table(&TableName::qualified("a", "b")).is_some());
    assert!(spec.catalog().table(&TableName::qualified("MySchema", "Orders")).is_some());
    assert!(spec.catalog().table(&TableName::qualified("myschema", "orders")).is_some());
}

#[test]
fn session_search_path_defaults_and_accepts_custom_empty_duplicate_and_absent_schemas() {
    let absent = parse_schema_toml(SESSION_TABLES_TOML).expect("default search_path");
    assert_eq!(absent.session().search_path, vec![SchemaName::public()]);

    let empty_session = parse_schema_toml(&with_session("[session]")).expect("empty [session]");
    assert_eq!(empty_session.session().search_path, vec![SchemaName::public()]);

    let custom =
        parse_schema_toml(&with_session("[session]\nsearch_path = [\"analytics\", \"public\"]"))
            .expect("custom search_path");
    assert_eq!(
        custom.session().search_path,
        vec![SchemaName::new("analytics"), SchemaName::public()]
    );

    let empty_path = parse_schema_toml(&with_session("[session]\nsearch_path = []"))
        .expect("empty search_path is valid");
    assert!(empty_path.session().search_path.is_empty());

    let duplicates_and_absent = parse_schema_toml(&with_session(
        "[session]\nsearch_path = [\"missing\", \"MySchema\", \"public\", \"public\"]",
    ))
    .expect("duplicates and schemas not in catalog are valid");
    assert_eq!(
        duplicates_and_absent.session().search_path,
        vec![
            SchemaName::new("missing"),
            SchemaName::new("MySchema"),
            SchemaName::public(),
            SchemaName::public(),
        ]
    );
}

#[test]
fn session_search_path_does_not_affect_omitted_table_or_axiom_schemas() {
    let input = r#"
[session]
search_path = ["analytics"]

[[tables]]
name = "users"
columns = [{ name = "id", type = "int" }]

[[tables]]
name = "orders"
columns = [{ name = "user_id", type = "int" }]

[[axioms]]
kind = "unique"
table = "users"
columns = ["id"]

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
    let spec = parse_schema_toml(input).expect("omitted schemas stay in public");
    assert_eq!(spec.session().search_path, vec![SchemaName::new("analytics")]);
    assert!(spec.catalog().table(&TableName::public("users")).is_some());
    assert!(spec.catalog().table(&TableName::qualified("analytics", "users")).is_none());
    assert_eq!(
        axiom_labels(&spec),
        [
            ("unique(public.users.id)", Some(TableName::public("users"))),
            ("not_null(public.users.id)", Some(TableName::public("users"))),
            (
                "foreign_key(public.orders.user_id -> public.users.id)",
                Some(TableName::public("orders"))
            ),
        ]
    );
}

#[test]
fn rejects_empty_and_nul_table_and_schema_names_with_spans() {
    let cases = [
        (
            "[[tables]]\nschema = \"\"\nname = \"orders\"\ncolumns = [{ name = \"id\", type = \"int\" }]",
            "schema name cannot be empty",
            "\"\"",
        ),
        (
            "[[tables]]\nname = \"\"\ncolumns = [{ name = \"id\", type = \"int\" }]",
            "table name cannot be empty",
            "\"\"",
        ),
        (
            "[[tables]]\nschema = \"pub\\u0000lic\"\nname = \"orders\"\ncolumns = [{ name = \"id\", type = \"int\" }]",
            "schema name cannot contain a NUL byte",
            "\"pub\\u0000lic\"",
        ),
        (
            "[[tables]]\nname = \"ord\\u0000ers\"\ncolumns = [{ name = \"id\", type = \"int\" }]",
            "table name cannot contain a NUL byte",
            "\"ord\\u0000ers\"",
        ),
    ];
    for (input, expected_fragment, expected_span_text) in cases {
        let err = parse_schema_toml(input).expect_err("invalid identifier should fail");
        assert!(err.to_string().contains(expected_fragment), "{err}");
        assert_eq!(span_text(input, &err), expected_span_text);
    }
}

#[test]
fn rejects_empty_and_nul_axiom_identifiers_with_spans() {
    let base = "[[tables]]\nname = \"orders\"\ncolumns = [{ name = \"id\", type = \"int\" }]\n";
    let axiom_cases = [
        (
            "[[axioms]]\nkind = \"unique\"\nschema = \"\"\ntable = \"orders\"\ncolumns = [\"id\"]",
            "schema name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"unique\"\ntable = \"\"\ncolumns = [\"id\"]",
            "table name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"not_null\"\nschema = \"a\\u0000b\"\ntable = \"orders\"\ncolumn = \"id\"",
            "schema name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"not_null\"\ntable = \"a\\u0000b\"\ncolumn = \"id\"",
            "table name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_schema = \"\"\nchild_table = \"orders\"\nchild_column = \"id\"\nparent_table = \"orders\"\nparent_column = \"id\"",
            "schema name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"id\"\nparent_schema = \"p\\u0000s\"\nparent_table = \"orders\"\nparent_column = \"id\"",
            "schema name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"\"\nchild_column = \"id\"\nparent_table = \"orders\"\nparent_column = \"id\"",
            "table name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"id\"\nparent_table = \"p\\u0000t\"\nparent_column = \"id\"",
            "table name cannot contain a NUL byte",
        ),
    ];
    for (axiom, expected_fragment) in axiom_cases {
        let input = format!("{base}{axiom}");
        assert_toml_parse_error_with_span(&input, expected_fragment);
    }
}

#[test]
fn rejects_empty_and_nul_column_names_in_tables_and_axioms_with_spans() {
    let table_cases = [
        (
            "[[tables]]\nname = \"orders\"\ncolumns = [{ name = \"\", type = \"int\" }]",
            "column name cannot be empty",
            "\"\"",
        ),
        (
            "[[tables]]\nname = \"orders\"\ncolumns = [{ name = \"id\\u0000x\", type = \"int\" }]",
            "column name cannot contain a NUL byte",
            "\"id\\u0000x\"",
        ),
    ];
    for (input, expected_fragment, expected_span_text) in table_cases {
        let err = parse_schema_toml(input).expect_err("invalid column name should fail");
        assert!(err.to_string().contains(expected_fragment), "{err}");
        assert_eq!(span_text(input, &err), expected_span_text);
    }

    let base = "[[tables]]\nname = \"orders\"\ncolumns = [{ name = \"id\", type = \"int\" }]\n";
    let axiom_cases = [
        (
            "[[axioms]]\nkind = \"unique\"\ntable = \"orders\"\ncolumns = [\"\"]",
            "column name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"unique\"\ntable = \"orders\"\ncolumns = [\"id\", \"c\\u0000x\"]",
            "column name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"not_null\"\ntable = \"orders\"\ncolumn = \"\"",
            "column name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"not_null\"\ntable = \"orders\"\ncolumn = \"c\\u0000x\"",
            "column name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"\"\nparent_table = \"orders\"\nparent_column = \"id\"",
            "column name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"c\\u0000k\"\nparent_table = \"orders\"\nparent_column = \"id\"",
            "column name cannot contain a NUL byte",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"id\"\nparent_table = \"orders\"\nparent_column = \"\"",
            "column name cannot be empty",
        ),
        (
            "[[axioms]]\nkind = \"foreign_key\"\nchild_table = \"orders\"\nchild_column = \"id\"\nparent_table = \"orders\"\nparent_column = \"p\\u0000k\"",
            "column name cannot contain a NUL byte",
        ),
    ];
    for (axiom, expected_fragment) in axiom_cases {
        let input = format!("{base}{axiom}");
        assert_toml_parse_error_with_span(&input, expected_fragment);
    }
}

#[test]
fn rejects_invalid_search_path_entries_with_spans() {
    let empty_entry = with_session("[session]\nsearch_path = [\"\"]");
    let err = parse_schema_toml(&empty_entry).expect_err("empty search_path entry");
    assert!(err.to_string().contains("search_path schema name cannot be empty"), "{err}");
    assert_eq!(span_text(&empty_entry, &err), "[\"\"]");

    let nul_entry = with_session("[session]\nsearch_path = [\"public\", \"a\\u0000b\"]");
    let err = parse_schema_toml(&nul_entry).expect_err("NUL search_path entry");
    assert!(err.to_string().contains("search_path schema name cannot contain a NUL byte"), "{err}");
    assert_eq!(span_text(&nul_entry, &err), "[\"public\", \"a\\u0000b\"]");

    let dollar_user = with_session("[session]\nsearch_path = [\"$user\", \"public\"]");
    let err = parse_schema_toml(&dollar_user).expect_err("$user in search_path");
    let msg = err.to_string();
    assert!(msg.contains("$user"), "{msg}");
    assert!(msg.contains("database role"), "{msg}");
    assert!(msg.contains("concrete schema names"), "{msg}");
    assert_eq!(span_text(&dollar_user, &err), "[\"$user\", \"public\"]");

    let non_string = with_session("[session]\nsearch_path = [1]");
    let err = parse_schema_toml(&non_string).expect_err("non-string search_path entry");
    assert!(matches!(err, FrontendError::TomlParse { .. }), "{err:?}");
    assert_eq!(span_text(&non_string, &err), "1");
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
    ("kind = \"not_null\"\ntable = \"users\"\ncolumn = \"\"", "column name cannot be empty"),
];

#[test]
fn axiom_messages() {
    let base = "[[tables]]\nname = \"users\"\ncolumns = [{ name = \"id\", type = \"int\" }]\n";
    for (entry, expected_message) in AXIOM_MESSAGES {
        let input = format!("{base}[[axioms]]\n{entry}\n");
        let err = parse_schema_toml(&input).expect_err("malformed axiom should fail");
        let FrontendError::TomlParse { message, span } = &err else {
            panic!("expected TomlParse for `{entry}`, got {err:?}");
        };
        assert_eq!(message, expected_message, "for `{entry}`");
        assert!(span.is_some(), "expected a span for `{entry}`");
        assert_eq!(span_text(&input, &err), "[[axioms]]", "span of `{entry}`");
    }
}

const TOTALS_TABLES_TOML: &str = r#"
[[tables]]
name = "orders"
columns = [{ name = "amount", type = "int" }]

[[tables]]
name = "out"
columns = [{ name = "total", type = "int" }]

[[tables]]
name = "transactions"
columns = [{ name = "status", type = "int" }]

[[tables]]
name = "blocks"
columns = [{ name = "tx_count", type = "int" }]
"#;

const TOTALS_AXIOMS_TOML: &str = r#"
[[axioms]]
kind = "preserves_sum"
input_table = "orders"
input_column = "amount"
output_table = "out"
output_column = "total"

[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "blocks"

[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "blocks"
output_column = "tx_count"
"#;

#[test]
fn totals_axioms_bind() {
    let input = format!("{TOTALS_TABLES_TOML}{TOTALS_AXIOMS_TOML}");
    let spec = parse_schema_toml(&input).expect("totals axioms should load and bind");
    assert_eq!(
        axiom_labels(&spec),
        vec![
            (
                "preserves_sum(public.orders.amount -> public.out.total)",
                Some(TableName::public("out")),
            ),
            ("preserves_count(public.transactions)", Some(TableName::public("blocks"))),
            (
                "preserves_count(public.transactions -> public.blocks.tx_count)",
                Some(TableName::public("blocks")),
            ),
        ]
    );

    let keyed = format!("{KEYED_TABLES_TOML}{KEYED_AXIOMS_TOML}");
    let spec = parse_schema_toml(&keyed).expect("keyed totals axioms should load and bind");
    let blocks = Some(TableName::public("blocks"));
    assert_eq!(
        axiom_labels(&spec),
        vec![
            (
                "preserves_sum(public.orders.amount -> public.blocks.total, by = (block_hash -> hash))",
                blocks.clone(),
            ),
            (
                "preserves_count(public.transactions -> public.blocks.tx_count, by = (block_hash -> hash))",
                blocks.clone(),
            ),
            ("preserves_count(public.transactions, by = (token, interval))", blocks),
        ]
    );
}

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

const KEYED_AXIOMS_TOML: &str = r#"
[[axioms]]
kind = "preserves_sum"
input_table = "orders"
input_column = "amount"
output_table = "blocks"
output_column = "total"
by = [["block_hash", "hash"]]

[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "blocks"
output_column = "tx_count"
by = [["block_hash", "hash"]]

[[axioms]]
kind = "preserves_count"
input_table = "transactions"
output_table = "blocks"
by = [["token", "token"], ["interval", "interval"]]
"#;

#[test]
fn by_key_type_mismatch_axiom_is_refused() {
    let input = format!(
        "{KEYED_TABLES_TOML}\n\
         [[axioms]]\n\
         kind = \"preserves_count\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         by = [[\"block_hash\", \"interval\"]]\n"
    );
    let err = parse_schema_toml(&input).expect_err("text and int keys cannot be compared");
    assert_eq!(
        err.to_string(),
        "`preserves_count`: key `block_hash` is TEXT, but `interval` is INT"
    );
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert!(matches!(source, LawError::KeyTypeMismatch { .. }), "{source:?}");
    assert_eq!(span, None);
}

#[test]
fn filtered_axiom_is_refused() {
    let input = format!(
        "{TOTALS_TABLES_TOML}\n\
         [[axioms]]\n\
         kind = \"preserves_count\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         filtered = true\n"
    );
    let err = parse_schema_toml(&input).expect_err("filtered cannot be used in an axiom");
    assert_eq!(err.to_string(), "`preserves_count`: `filtered = true` cannot be used in an axiom");
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(
        source,
        LawError::FilteredRefused {
            law: LawName::new("preserves_count"),
            reason: FilterRefusal::InAxiom,
        }
    );
    assert_eq!(span, None);
}

#[test]
fn preserves_sum_filtered_axiom_is_refused() {
    let input = format!(
        "{TOTALS_TABLES_TOML}\n\
         [[axioms]]\n\
         kind = \"preserves_sum\"\n\
         input_table = \"orders\"\n\
         input_column = \"amount\"\n\
         output_table = \"out\"\n\
         output_column = \"total\"\n\
         filtered = true\n"
    );
    let err = parse_schema_toml(&input).expect_err("filtered cannot be used in an axiom");
    assert_eq!(err.to_string(), "`preserves_sum`: `filtered = true` cannot be used in an axiom");
    let FrontendError::Law { source, span } = err else {
        panic!("expected Law, got {err:?}");
    };
    assert_eq!(
        source,
        LawError::FilteredRefused {
            law: LawName::new("preserves_sum"),
            reason: FilterRefusal::InAxiom,
        }
    );
    assert_eq!(span, None);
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

const NO_OVERLAP_AXIOMS_TOML: &str = r#"
[[axioms]]
kind = "no_overlap"
table = "candles"
start = "open_time"
end = "close_time"

[[axioms]]
kind = "no_overlap"
table = "candles"
start = "open_time"
end = "close_time"
by = []

[[axioms]]
kind = "no_overlap"
table = "candles"
start = "open_time"
end = "close_time"
by = ["token"]

[[axioms]]
kind = "no_overlap"
schema = "analytics"
table = "candles"
start = "open_time"
end = "close_time"
by = ["token", "interval"]
"#;

fn no_overlap_axiom_error(fields: &str) -> FrontendError {
    let input = format!(
        "{CANDLES_TABLES_TOML}\n[[axioms]]\nkind = \"no_overlap\"\ntable = \"candles\"\n{fields}\n"
    );
    parse_schema_toml(&input).expect_err("a bad no_overlap axiom must be refused")
}

#[test]
fn no_overlap_axioms_bind_and_reject_bad_bounds() {
    let input = format!("{CANDLES_TABLES_TOML}{NO_OVERLAP_AXIOMS_TOML}");
    let spec = parse_schema_toml(&input).expect("no_overlap axioms should load and bind");
    let public = Some(TableName::public("candles"));
    let analytics = Some(TableName::qualified("analytics", "candles"));
    assert_eq!(
        axiom_labels(&spec),
        vec![
            ("no_overlap(public.candles.open_time, public.candles.close_time)", public.clone()),
            ("no_overlap(public.candles.open_time, public.candles.close_time)", public.clone()),
            ("no_overlap(public.candles.open_time, public.candles.close_time, by = token)", public,),
            (
                "no_overlap(analytics.candles.open_time, analytics.candles.close_time, by = (token, interval))",
                analytics,
            ),
        ]
    );

    let err = no_overlap_axiom_error("start = \"token\"\nend = \"close_time\"");
    assert_eq!(err.to_string(), "`no_overlap`: `token` is TEXT, which has no ordering");
    assert!(matches!(
        err,
        FrontendError::Law { source: LawError::NotOrderable { .. }, span: None }
    ));
    let err = no_overlap_axiom_error("start = \"open_date\"\nend = \"close_at\"");
    assert_eq!(
        err.to_string(),
        "`no_overlap`: range bound `open_date` is DATE, but `close_at` is TIMESTAMP"
    );
    assert!(matches!(
        err,
        FrontendError::Law { source: LawError::BoundTypeMismatch { .. }, span: None }
    ));
    let err = no_overlap_axiom_error(
        "start = \"open_time\"\nend = \"close_time\"\nby = [\"token\", \"token\"]",
    );
    assert_eq!(err.to_string(), "duplicate column name `token`");
    let FrontendError::Ir { source, .. } = err else {
        panic!("expected Ir, got {err:?}");
    };
    assert_eq!(source, IrError::DuplicateColumnName(ColumnName::new("token")));
}

fn bounded_axioms_toml(law: &str) -> String {
    format!(
        "{KEYED_TABLES_TOML}\n\
         [[axioms]]\n\
         kind = \"{law}\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         \n\
         [[axioms]]\n\
         kind = \"{law}\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         output_column = \"tx_count\"\n\
         \n\
         [[axioms]]\n\
         kind = \"{law}\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         output_column = \"total\"\n\
         by = [[\"block_hash\", \"hash\"]]\n"
    )
}

fn filtered_bounded_axiom_toml(law: &str) -> String {
    format!(
        "{KEYED_TABLES_TOML}\n\
         [[axioms]]\n\
         kind = \"{law}\"\n\
         input_table = \"transactions\"\n\
         output_table = \"blocks\"\n\
         filtered = true\n"
    )
}

#[test]
fn at_most_once_and_at_least_once_axioms_bind_and_refuse_filtered() {
    for law in ["at_most_once", "at_least_once"] {
        let spec = parse_schema_toml(&bounded_axioms_toml(law)).expect("bound axioms should bind");
        let blocks = Some(TableName::public("blocks"));
        let expected = [
            format!("{law}(public.transactions)"),
            format!("{law}(public.transactions -> public.blocks.tx_count)"),
            format!("{law}(public.transactions -> public.blocks.total, by = (block_hash -> hash))"),
        ];
        let expected: Vec<(&str, Option<TableName>)> =
            expected.iter().map(|text| (text.as_str(), blocks.clone())).collect();
        assert_eq!(axiom_labels(&spec), expected);
        assert!(spec.axioms().iter().all(|claim| claim.label.law == LawName::new(law)));

        let err = parse_schema_toml(&filtered_bounded_axiom_toml(law))
            .expect_err("filtered cannot be used in an axiom");
        assert_eq!(
            err.to_string(),
            format!("`{law}`: `filtered = true` cannot be used in an axiom")
        );
        let FrontendError::Law { source, span } = err else {
            panic!("expected Law, got {err:?}");
        };
        assert_eq!(
            source,
            LawError::FilteredRefused { law: LawName::new(law), reason: FilterRefusal::InAxiom }
        );
        assert_eq!(span, None);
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

fn finite_axiom(column: &str) -> String {
    format!(
        "{READINGS_TOML}\n[[axioms]]\nkind = \"finite\"\ntable = \"readings\"\ncolumn = \"{column}\"\n"
    )
}

#[test]
fn finite_axioms_load_on_numeric_columns_only() {
    let readings = Some(TableName::public("readings"));
    for column in ["price", "total"] {
        let spec = parse_schema_toml(&finite_axiom(column)).expect("a numeric column loads");
        let label = format!("finite(public.readings.{column})");
        assert_eq!(axiom_labels(&spec), vec![(label.as_str(), readings.clone())]);
    }
    let err = parse_schema_toml(&finite_axiom("units")).expect_err("an int column is refused");
    assert_eq!(err.to_string(), "`finite`: `units` is INT, but the law needs NUMERIC");
}

#[test]
fn text_order_requires_an_explicit_supported_session_setting() {
    let input = |setting| with_session(&format!("[session]\ntext_collation = \"{setting}\""));
    let schema = parse_schema_toml(&input("builtin_c_utf8")).unwrap();
    assert_ne!(schema.session(), &SessionSettings::default());
    for other in ["C.UTF-8", "en_US.UTF-8", "icu", ""] {
        assert!(parse_schema_toml(&input(other)).is_err(), "{other}");
    }
}
