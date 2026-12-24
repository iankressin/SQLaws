use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
use sqlws_ir::{Claim, ColumnName, LawName, RelationName, SchemaName};
use sqlws_laws::{
    Call, Form, Host, LawError, OutputContract, Param, Params, Site, SqlText, Value, axiom_subject,
    bind, forms, params,
};

use crate::Dialect;
use crate::directives::laws_with_form;
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::schema::{SchemaSpec, named_column_type, validate_identifier};

const KIND: &str = "kind";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FieldKind {
    Table,
    Schema,
    Column,
    Columns,
    Flag,
    Keyword(&'static [&'static str]),
    Output,
    Reference,
    KeyMap,
    Predicate,
}

#[derive(Clone, Copy, Debug)]
struct Field {
    name: &'static str,
    kind: FieldKind,
    required: bool,
}

const fn field(name: &'static str, kind: FieldKind, required: bool) -> Field {
    Field { name, kind, required }
}

#[doc = "A query law with the same table lookup rules as a `-- @law` directive. An output declaration is a column count, an array of names or an array of `[name, type]` pairs with `schema.toml` types."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LawCall(pub Call);

#[doc = "An input assumption in `[[axioms]]` format. Omitted schemas default to `public`."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AxiomCall(pub Call);

#[derive(Debug)]
pub(crate) struct SchemaAxiom(pub(crate) Call);

impl<'de> Deserialize<'de> for LawCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = deserializer.deserialize_map(DeclarationVisitor(Form::Law))?;
        declared_call(Form::Law, entry).map(|(call, _)| Self(call))
    }
}

impl<'de> Deserialize<'de> for AxiomCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = deserializer.deserialize_map(DeclarationVisitor(Form::Axiom))?;
        let (call, params) = declared_call(Form::Axiom, entry)?;
        Ok(Self(with_default_schemas(call, &params, &SchemaName::public())))
    }
}

impl AxiomCall {
    /// Defers omitted schema names until binding against the selected session.
    ///
    /// # Errors
    /// Rejects malformed axiom declarations.
    pub fn deserialize_for_schema<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        SchemaAxiom::deserialize(deserializer).map(|SchemaAxiom(call)| Self(call))
    }
}

impl<'de> Deserialize<'de> for SchemaAxiom {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = deserializer.deserialize_map(DeclarationVisitor(Form::Axiom))?;
        declared_call(Form::Axiom, entry).map(|(call, _)| Self(call))
    }
}

struct DeclarationVisitor(Form);

impl<'de> Visitor<'de> for DeclarationVisitor {
    type Value = toml::Table;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Form::Law => "a law table",
            Form::Axiom => "an axiom table",
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entry = toml::Table::new();
        while let Some((key, value)) = map.next_entry::<String, toml::Value>()? {
            if entry.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate field `{key}`")));
            }
            entry.insert(key, value);
        }
        Ok(entry)
    }
}

fn declared_call<E: de::Error>(form: Form, entry: toml::Table) -> Result<(Call, Params), E> {
    let (law, params) = declared_law(form, entry.get(KIND))?;
    let call = read_call(form, law, &params, entry)?;
    Ok((call, params))
}

pub(crate) fn normalize_call(call: &Call, dialect: Dialect) -> Call {
    let column = |name: &ColumnName| ColumnName::new(dialect.catalog_ident(name.as_str()));
    let mut normalized = Call::new(call.law().clone());
    for (field, value) in call.fields() {
        let value = match value {
            Value::Table(name) => {
                Value::Table(RelationName::new(dialect.catalog_ident(name.as_str())))
            }
            Value::Schema(name) => {
                Value::Schema(SchemaName::new(dialect.catalog_ident(name.as_str())))
            }
            Value::Column(name) => Value::Column(column(name)),
            Value::Columns(names) => Value::Columns(names.iter().map(column).collect()),
            Value::Pairs(pairs) => {
                Value::Pairs(pairs.iter().map(|(from, to)| (column(from), column(to))).collect())
            }
            Value::Output(OutputContract::Names(names)) => {
                Value::Output(OutputContract::Names(names.iter().map(column).collect()))
            }
            Value::Output(OutputContract::Typed(columns)) => Value::Output(OutputContract::Typed(
                columns.iter().map(|(name, ty)| (column(name), *ty)).collect(),
            )),
            Value::Output(OutputContract::Width(_))
            | Value::Keyword(_)
            | Value::Reference(_)
            | Value::Flag(_)
            | Value::Predicate(_) => value.clone(),
        };
        normalized = normalized.with(field, value);
    }
    normalized
}

pub(crate) fn bind_axioms(
    calls: &[Call],
    schema: &SchemaSpec,
) -> Result<Vec<Claim>, FrontendError> {
    let host = SessionHost { schema, zero_divisors: None, output: None, references: None };
    let mut claims = Vec::with_capacity(calls.len());
    for call in calls {
        let call = normalize_call(call, schema.dialect());
        let bound = bind_axiom(call, &host, &schema.default_schema);
        claims.extend(bound.map_err(|error| law_error(error, None))?);
    }
    Ok(claims)
}

fn bind_axiom(
    call: Call,
    host: &SessionHost<'_>,
    schema: &SchemaName,
) -> Result<Vec<Claim>, LawError> {
    let law_params = params(call.law())?;
    let call = with_default_schemas(call, &law_params, schema);
    let subject = host.relation(&axiom_subject(&call)?)?;
    bind(&call, &Site { subject: &subject, host, form: Form::Axiom })
}

fn declared_law<E: de::Error>(
    form: Form,
    kind: Option<&toml::Value>,
) -> Result<(LawName, Params), E> {
    let Some(kind) = kind else { return Err(E::missing_field(KIND)) };
    let Some(name) = kind.as_str() else {
        return Err(E::custom(format!("invalid type for `{KIND}`: expected a string")));
    };
    let law = LawName::new(name);
    let has_form = forms(&law).is_ok_and(|forms| forms.has(form));
    let Some(params) = params(&law).ok().filter(|_| has_form) else {
        let laws = laws_with_form(form);
        return Err(E::custom(format!("unknown variant `{name}`, {}", one_of(&laws, "variants"))));
    };
    Ok((law, params))
}

fn read_call<E: de::Error>(
    form: Form,
    law: LawName,
    params: &Params,
    entry: toml::Table,
) -> Result<Call, E> {
    let fields = call_fields(form, params);
    let mut call = Call::new(law);
    for (key, value) in entry.into_iter().filter(|(key, _)| key != KIND) {
        let Some(field) = fields.iter().find(|field| field.name == key) else {
            let known = params.fields(form);
            return Err(E::custom(format!("unknown field `{key}`, {}", one_of(&known, "fields"))));
        };
        call = call.with(field.name, field_value(field, &value)?);
    }
    let is_missing = |field: &&Field| field.required && call.get(field.name).is_none();
    if let Some(field) = fields.iter().find(is_missing) {
        return Err(E::missing_field(field.name));
    }
    Ok(call)
}

fn with_default_schemas(call: Call, params: &Params, schema: &SchemaName) -> Call {
    let fields = call_fields(Form::Axiom, params).into_iter();
    fields.filter(|field| field.kind == FieldKind::Schema).fold(call, |call, field| {
        if call.get(field.name).is_some() {
            return call;
        }
        call.with(field.name, Value::Schema(schema.clone()))
    })
}

fn one_of<T: fmt::Display>(names: &[T], nothing: &str) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match quoted.as_slice() {
        [] => format!("there are no {nothing}"),
        [only] => format!("expected {only}"),
        [first, second] => format!("expected {first} or {second}"),
        [..] => format!("expected one of {}", quoted.join(", ")),
    }
}

fn call_fields(form: Form, params: &Params) -> Vec<Field> {
    let mut fields = match form {
        Form::Law => Vec::new(),
        Form::Axiom => vec![
            field(params.subject.table, FieldKind::Table, true),
            field(params.subject.schema, FieldKind::Schema, false),
        ],
    };
    for param in params.positional {
        push_fields(param, true, &mut fields);
    }
    for param in params.options {
        push_fields(param, false, &mut fields);
    }
    fields
}

fn push_fields(param: &Param, positional: bool, fields: &mut Vec<Field>) {
    match *param {
        Param::Table { table, schema } => fields.extend([
            field(table, FieldKind::Table, positional),
            field(schema, FieldKind::Schema, false),
        ]),
        Param::TableColumn { table, schema, column } => fields.extend([
            field(table, FieldKind::Table, positional),
            field(schema, FieldKind::Schema, false),
            field(column, FieldKind::Column, positional),
        ]),
        Param::Column(name) => fields.push(field(name, FieldKind::Column, positional)),
        Param::Columns(name) => fields.push(field(name, FieldKind::Columns, positional)),
        Param::Keyword { field: name, choices } => {
            fields.push(field(name, FieldKind::Keyword(choices), positional));
        }
        Param::Output(name) => fields.push(field(name, FieldKind::Output, positional)),
        Param::Reference(name) => fields.push(field(name, FieldKind::Reference, positional)),
        Param::Flag(name) => fields.push(field(name, FieldKind::Flag, false)),
        Param::KeyMap(name) => fields.push(field(name, FieldKind::KeyMap, false)),
        Param::Predicate(name) => fields.push(field(name, FieldKind::Predicate, positional)),
        Param::Arrow(from, to) => {
            push_fields(from, positional, fields);
            push_fields(to, positional, fields);
        }
        Param::OptionalArrow(from, to) => {
            push_fields(from, positional, fields);
            push_fields(to, false, fields);
        }
    }
}

fn field_value<E: de::Error>(field: &Field, value: &toml::Value) -> Result<Value, E> {
    match field.kind {
        FieldKind::Table => Ok(Value::Table(RelationName::new(name(field, value, "table name")?))),
        FieldKind::Schema => Ok(Value::Schema(SchemaName::new(name(field, value, "schema name")?))),
        FieldKind::Column => Ok(Value::Column(ColumnName::new(name(field, value, "column name")?))),
        FieldKind::Columns => {
            let names = strings(value).ok_or_else(|| invalid_type(field, "an array of strings"))?;
            names.into_iter().map(column_name).collect::<Result<_, _>>().map(Value::Columns)
        }
        FieldKind::Output => output_contract(field, value).map(Value::Output),
        FieldKind::Reference => name(field, value, "reference name").map(Value::Reference),
        FieldKind::Keyword(choices) => choices
            .iter()
            .copied()
            .find(|&word| Some(word) == value.as_str())
            .map(Value::Keyword)
            .ok_or_else(|| invalid_type(field, &choices.join(" or "))),
        FieldKind::Flag => {
            value.as_bool().map(Value::Flag).ok_or_else(|| invalid_type(field, "a boolean"))
        }
        FieldKind::KeyMap => {
            let pairs = string_pairs(value)
                .ok_or_else(|| invalid_type(field, "an array of [from, to] string pairs"))?;
            let columns =
                pairs.into_iter().map(|[from, to]| Ok((column_name(from)?, column_name(to)?)));
            columns.collect::<Result<_, _>>().map(Value::Pairs)
        }
        FieldKind::Predicate => {
            let text = value.as_str().ok_or_else(|| invalid_type(field, "a string"))?;
            let sql = SqlText::new(text);
            sql.map(Value::Predicate)
                .map_err(|error| E::custom(format!("`{}` {error}", field.name)))
        }
    }
}

fn output_contract<E: de::Error>(field: &Field, value: &toml::Value) -> Result<OutputContract, E> {
    if let Some(width) = value.as_integer().and_then(|width| usize::try_from(width).ok())
        && width > 0
    {
        return Ok(OutputContract::Width(width));
    }
    if let Some(names) = strings(value).filter(|names| !names.is_empty()) {
        let names = names.into_iter().map(column_name);
        return names.collect::<Result<_, _>>().map(OutputContract::Names);
    }
    let pairs = string_pairs(value).filter(|pairs| !pairs.is_empty()).ok_or_else(|| {
        invalid_type(field, "a positive integer, an array of names or an array of [name, type]")
    })?;
    let columns =
        pairs.into_iter().map(|[name, ty]| Ok((column_name(name)?, named_column_type(ty)?)));
    columns.collect::<Result<_, _>>().map(OutputContract::Typed)
}

fn name<E: de::Error>(field: &Field, value: &toml::Value, kind: &str) -> Result<String, E> {
    let text = value.as_str().ok_or_else(|| invalid_type(field, "a string"))?;
    validate_identifier(kind, text.to_owned())
}

fn column_name<E: de::Error>(name: &str) -> Result<ColumnName, E> {
    validate_identifier("column name", name.to_owned()).map(ColumnName::new)
}

fn strings(value: &toml::Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(toml::Value::as_str).collect()
}

fn string_pairs(value: &toml::Value) -> Option<Vec<[&str; 2]>> {
    value.as_array()?.iter().map(|pair| strings(pair)?.try_into().ok()).collect()
}

fn invalid_type<E: de::Error>(field: &Field, expected: &str) -> E {
    E::custom(format!("invalid type for `{}`: expected {expected}", field.name))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde::Deserialize;
    use serde::de::value::Error;
    use sqlws_ir::{ColumnName, ColumnType, LawName, NumericTypmod, SchemaName, SqlType};
    use sqlws_laws::{
        Call, Form, OutputContract, Param, Params, SqlText, SubjectFields, Value, forms, names,
        params,
    };

    use super::{
        AxiomCall, call_fields, declared_call, normalize_call, read_call, with_default_schemas,
    };
    use crate::Dialect;
    use crate::directives::test_support::{CONDITION, COUNTED, INTERVAL, KEYED, call, law};

    type Case = (&'static str, Result<Call, &'static str>);

    fn assert_reads(read: impl Fn(toml::Table) -> Result<Call, Error>, base: &str, cases: &[Case]) {
        for (extra, expected) in cases {
            let text = format!("{base}\n{extra}");
            let call = read(toml::from_str(&text).unwrap()).map_err(|error| error.to_string());
            assert_eq!(call, expected.clone().map_err(str::to_owned), "{text:?}");
        }
    }

    #[test]
    fn normalization_reaches_maps_and_outputs_and_preserves_non_identifier_values() {
        let sample = |from: &str, to: &str| {
            let names = OutputContract::Names(vec![ColumnName::new(from)]);
            let typed = OutputContract::Typed(vec![(ColumnName::new(to), SqlType::Int.into())]);
            Call::new(LawName::new("Sample"))
                .with("Table", Value::table(from))
                .with("schema", Value::schema(to))
                .with("column", Value::column(from))
                .with("columns", Value::columns(&[from, to]))
                .with("by", Value::pairs(&[(from, to)]))
                .with("names", Value::Output(names))
                .with("typed", Value::Output(typed))
                .with("width", Value::Output(OutputContract::Width(2)))
                .with("reference", Value::Reference("Before/Query.sql".to_owned()))
                .with("word", Value::Keyword("Keep"))
                .with("flag", Value::Flag(true))
                .with("condition", Value::Predicate(SqlText::new("Order.ID > 0").unwrap()))
        };
        let (from, to) = ("Order.ID", "User ID");
        let call = sample(from, to);
        for &dialect in Dialect::registered() {
            let expected = sample(&dialect.catalog_ident(from), &dialect.catalog_ident(to));
            assert_eq!(normalize_call(&call, dialect), expected, "{dialect:?}");
        }
    }

    #[test]
    fn call_fields_are_the_registry_fields_of_each_open_form() {
        for form in [Form::Law, Form::Axiom] {
            for law in names().into_iter().filter(|law| forms(law).unwrap().has(form)) {
                let law_params = params(&law).unwrap();
                let read: BTreeSet<&str> =
                    call_fields(form, &law_params).iter().map(|field| field.name).collect();
                let registry: BTreeSet<&str> = law_params.fields(form).into_iter().collect();
                assert_eq!(read, registry, "{form} {law}");
            }
        }
    }

    #[test]
    fn query_only_laws_are_refused_as_axioms() {
        for name in names().into_iter().filter(|law| !forms(law).unwrap().has(Form::Axiom)) {
            let text = format!("kind = '{name}'\ntable = 't'\ncolumns = 2");
            let entry = toml::from_str(&text).unwrap();
            let error = declared_call::<Error>(Form::Axiom, entry).unwrap_err();
            let prefix = format!("unknown variant `{name}`,");
            assert!(error.to_string().starts_with(&prefix), "{error}");
        }
    }

    #[test]
    fn read_call_fills_public_schemas_and_reads_optional_key_map_columns_and_arrow_fields() {
        let table = call(&[&("table", Value::table("t")), &("schema", Value::schema("public"))]);
        let bounds =
            table.clone().with("start", Value::column("a")).with("end", Value::column("b"));
        let by = |names: &[&str]| Ok(bounds.clone().with("by", Value::columns(names)));
        let tables = Call::new(law())
            .with("output_table", Value::table("blocks"))
            .with("output_schema", Value::schema("public"))
            .with("input_table", Value::table("transactions"))
            .with("input_schema", Value::schema("public"));
        let named = tables.clone().with("output_column", Value::column("n"));
        let pairs = "invalid type for `by`: expected an array of [from, to] string pairs";
        let strings = "invalid type for `by`: expected an array of strings";
        let number = "invalid type for `output_column`: expected a string";
        let keyed = [
            ("", Ok(table.clone())),
            ("by = [['a', 'x']]", Ok(table.with("by", Value::pairs(&[("a", "x")])))),
            ("by = [['a']]", Err(pairs)),
        ];
        let interval = [
            ("", Ok(bounds.clone())),
            ("by = ['token', 'interval']", by(&["token", "interval"])),
            ("by = []", by(&[])),
            ("by = [['token', 'token']]", Err(strings)),
        ];
        let counted = [
            ("input_table = 'transactions'", Ok(tables)),
            ("input_table = 'transactions'\noutput_column = 'n'", Ok(named)),
            ("input_table = 'transactions'\noutput_column = 1", Err(number)),
            ("output_column = 'n'", Err("missing field `input_table`")),
        ];
        let interval_base = "table = 't'\nstart = 'a'\nend = 'b'";
        let counted_base = "output_table = 'blocks'";
        let read = |params| {
            move |entry| {
                let call = read_call(Form::Axiom, law(), params, entry)?;
                Ok(with_default_schemas(call, params, &SchemaName::public()))
            }
        };
        assert_reads(read(&KEYED), "table = 't'", &keyed);
        assert_reads(read(&INTERVAL), interval_base, &interval);
        assert_reads(read(&COUNTED), counted_base, &counted);
    }

    #[test]
    fn axiom_calls_keep_a_condition_as_written_and_refuse_text_that_is_not_one() {
        let sql = Value::Predicate(SqlText::new(" \"Unit Price\" > 0 ").unwrap());
        let table = ("table", Value::table("t"));
        let cases = [
            ("condition = ' \"Unit Price\" > 0 '", Ok(call(&[&table, &("condition", sql)]))),
            ("condition = ' '", Err("`condition` cannot be empty")),
            ("condition = \"a > '\\u0000'\"", Err("`condition` cannot contain a NUL byte")),
            ("condition = true", Err("invalid type for `condition`: expected a string")),
            ("", Err("missing field `condition`")),
        ];
        let read = |entry| read_call(Form::Axiom, law(), &CONDITION, entry);
        assert_reads(read, "table = 't'", &cases);
    }

    #[test]
    fn law_calls_keep_omitted_schemas_omitted_and_refuse_the_subject_table() {
        let orders = call(&[&("input_table", Value::table("orders"))]);
        let subject = "unknown field `output_table`, expected one of `input_table`, \
                       `input_schema`, `output_column`, `filtered`";
        let counted = [
            ("input_table = 'orders'", Ok(orders.clone())),
            (
                "input_table = 'orders'\ninput_schema = 'billing'",
                Ok(orders.with("input_schema", Value::schema("billing"))),
            ),
            ("input_table = 'orders'\noutput_table = 'out'", Err(subject)),
            ("", Err("missing field `input_table`")),
        ];
        assert_reads(|entry| read_call(Form::Law, law(), &COUNTED, entry), "", &counted);
    }

    #[test]
    fn law_calls_read_keywords_references_and_each_output_declaration() {
        let params = Params {
            positional: &[
                Param::Keyword { field: "direction", choices: &["forward", "reverse"] },
                Param::Output("shape"),
            ],
            options: &[Param::Reference("before")],
            subject: SubjectFields::TABLE,
        };
        let shape = |output| {
            let direction = ("direction", Value::Keyword("reverse"));
            call(&[&direction]).with("shape", Value::Output(output))
        };
        let names = ["id", "Order ID"].map(ColumnName::new).to_vec();
        let price = ColumnType::numeric(Some(NumericTypmod::from_raw(10, 2).unwrap()));
        let typed =
            vec![(ColumnName::new("id"), SqlType::Int.into()), (ColumnName::new("price"), price)];
        let reference = Value::Reference("x.sql".to_owned());
        let refused = "invalid type for `shape`: expected a positive integer, an array of names \
                       or an array of [name, type]";
        let cases = [
            ("shape = 2", Ok(shape(OutputContract::Width(2)))),
            ("shape = ['id', 'Order ID']", Ok(shape(OutputContract::Names(names)))),
            (
                "shape = [['id', 'int'], ['price', 'numeric(10,2)']]",
                Ok(shape(OutputContract::Typed(typed))),
            ),
            (
                "shape = 2\nbefore = 'x.sql'",
                Ok(shape(OutputContract::Width(2)).with("before", reference)),
            ),
            ("shape = 2\nbefore = ''", Err("reference name cannot be empty")),
            ("shape = 2\nbefore = 1", Err("invalid type for `before`: expected a string")),
            ("shape = 0", Err(refused)),
            ("shape = -1", Err(refused)),
            ("shape = []", Err(refused)),
            ("shape = ['id', ['price', 'int']]", Err(refused)),
            ("", Err("missing field `shape`")),
        ];
        let read = |entry| read_call(Form::Law, law(), &params, entry);
        assert_reads(read, "direction = 'reverse'", &cases);
        let sideways = [(
            "direction = 'sideways'\nshape = 2",
            Err("invalid type for `direction`: expected forward or reverse"),
        )];
        assert_reads(read, "", &sideways);
    }

    #[test]
    fn axiom_calls_keep_raw_names_fill_public_schemas_and_read_flags() {
        let foreign_key = Call::new(LawName::new("foreign_key"))
            .with("child_table", Value::table("Line.Items"))
            .with("child_schema", Value::schema("public"))
            .with("child_column", Value::column("Order ID"))
            .with("parent_schema", Value::schema("Billing"))
            .with("parent_table", Value::table("orders"))
            .with("parent_column", Value::column("id"));
        let unique = Call::new(LawName::new("unique"))
            .with("table", Value::table("t"))
            .with("schema", Value::schema("public"))
            .with("columns", Value::columns(&["a"]));
        let flag = "invalid type for `nulls_distinct`: expected a boolean";
        let cases: [Case; 3] = [
            (
                "kind = 'foreign_key'\nchild_table = 'Line.Items'\nchild_column = 'Order ID'\n\
                 parent_schema = 'Billing'\nparent_table = 'orders'\nparent_column = 'id'",
                Ok(foreign_key),
            ),
            ("kind = 'unique'\ntable = 't'\ncolumns = ['a']", Ok(unique)),
            ("kind = 'unique'\ntable = 't'\ncolumns = ['a']\nnulls_distinct = 'yes'", Err(flag)),
        ];
        let read = |entry| {
            AxiomCall::deserialize(toml::Value::Table(entry))
                .map(|AxiomCall(call)| call)
                .map_err(|error| serde::de::Error::custom(error.message()))
        };
        assert_reads(read, "", &cases);
    }
}
