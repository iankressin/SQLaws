use std::fmt;

use serde::de;
use sqlws_ir::{Catalog, Claim, ColumnName, LawName, RelationName, SchemaName};
use sqlws_laws::{
    Call, Form, Host, LawError, Param, Params, Site, Value, axiom_subject, bind, forms, params,
};

use crate::directives::laws_with_form;
use crate::error::{FrontendError, law_error};
use crate::host::SessionHost;
use crate::schema::validate_identifier;
use crate::temporal::SessionSettings;

const KIND: &str = "kind";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FieldKind {
    Table,
    Schema,
    Column,
    Columns,
    Flag,
    Keyword(&'static [&'static str]),
    QueryParameter,
    KeyMap,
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

pub(crate) fn axiom_call<E: de::Error>(entry: toml::Table) -> Result<Call, E> {
    let (law, params) = axiom_law(entry.get(KIND))?;
    read_call(law, &params, entry)
}

pub(crate) fn bind_axioms(
    calls: &[Call],
    catalog: &Catalog,
    session: &SessionSettings,
) -> Result<Vec<Claim>, FrontendError> {
    let host =
        SessionHost { catalog, session, zero_divisors: None, output: None, references: None };
    let mut claims = Vec::with_capacity(calls.len());
    for call in calls {
        claims.extend(bind_axiom(call, &host).map_err(|error| law_error(error, None))?);
    }
    Ok(claims)
}

fn bind_axiom(call: &Call, host: &SessionHost<'_>) -> Result<Vec<Claim>, LawError> {
    let subject = host.relation(&axiom_subject(call)?)?;
    bind(call, &Site { subject: &subject, host, form: Form::Axiom })
}

fn axiom_law<E: de::Error>(kind: Option<&toml::Value>) -> Result<(LawName, Params), E> {
    let Some(kind) = kind else { return Err(E::missing_field(KIND)) };
    let Some(name) = kind.as_str() else {
        return Err(E::custom(format!("invalid type for `{KIND}`: expected a string")));
    };
    let law = LawName::new(name);
    let has_axiom_form = forms(&law).is_ok_and(|forms| forms.has(Form::Axiom));
    let Some(params) = params(&law).ok().filter(|_| has_axiom_form) else {
        let laws = laws_with_form(Form::Axiom);
        return Err(E::custom(format!("unknown variant `{name}`, {}", one_of(&laws, "variants"))));
    };
    Ok((law, params))
}

fn read_call<E: de::Error>(law: LawName, params: &Params, entry: toml::Table) -> Result<Call, E> {
    let fields = axiom_fields(params);
    let mut call = Call::new(law);
    for (key, value) in entry.into_iter().filter(|(key, _)| key != KIND) {
        let Some(field) = fields.iter().find(|field| field.name == key) else {
            let known = params.fields(Form::Axiom);
            return Err(E::custom(format!("unknown field `{key}`, {}", one_of(&known, "fields"))));
        };
        call = call.with(field.name, field_value(field, &value)?);
    }
    for field in &fields {
        if call.get(field.name).is_some() {
            continue;
        }
        if field.required {
            return Err(E::missing_field(field.name));
        }
        match field.kind {
            FieldKind::Schema => call = call.with(field.name, Value::Schema(SchemaName::public())),
            FieldKind::Table
            | FieldKind::Column
            | FieldKind::Columns
            | FieldKind::Keyword(_)
            | FieldKind::QueryParameter
            | FieldKind::Flag
            | FieldKind::KeyMap => {}
        }
    }
    Ok(call)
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

fn axiom_fields(params: &Params) -> Vec<Field> {
    let mut fields = vec![
        field(params.subject.table, FieldKind::Table, true),
        field(params.subject.schema, FieldKind::Schema, false),
    ];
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
        Param::Reference(name) | Param::Output(name) => {
            fields.push(field(name, FieldKind::QueryParameter, positional));
        }
        Param::Flag(name) => fields.push(field(name, FieldKind::Flag, false)),
        Param::KeyMap(name) => fields.push(field(name, FieldKind::KeyMap, false)),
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
        FieldKind::QueryParameter => Err(E::custom(format!("{} requires a query", field.name))),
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
    }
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

    use serde::de::value::Error;
    use sqlws_ir::LawName;
    use sqlws_laws::{Call, Form, Value, forms, names, params};

    use super::{axiom_call, axiom_fields, read_call};
    use crate::directives::test_support::{COUNTED, INTERVAL, KEYED, call, law};

    type Case = (&'static str, Result<Call, &'static str>);

    fn assert_reads(read: impl Fn(toml::Table) -> Result<Call, Error>, base: &str, cases: &[Case]) {
        for (extra, expected) in cases {
            let text = format!("{base}\n{extra}");
            let call = read(toml::from_str(&text).unwrap()).map_err(|error| error.to_string());
            assert_eq!(call, expected.clone().map_err(str::to_owned), "{text:?}");
        }
    }

    #[test]
    fn axiom_fields_are_the_registry_fields() {
        let axiom_laws = names().into_iter().filter(|law| forms(law).unwrap().has(Form::Axiom));
        for law in axiom_laws {
            let law_params = params(&law).unwrap();
            let read: BTreeSet<&str> =
                axiom_fields(&law_params).iter().map(|field| field.name).collect();
            let registry: BTreeSet<&str> = law_params.fields(Form::Axiom).into_iter().collect();
            assert_eq!(read, registry, "{law}");
        }
    }

    #[test]
    fn query_only_laws_are_refused_as_axioms() {
        for name in names().into_iter().filter(|law| !forms(law).unwrap().has(Form::Axiom)) {
            let text = format!("kind = '{name}'\ntable = 't'\ncolumns = 2");
            let entry = toml::from_str(&text).unwrap();
            let error = axiom_call::<Error>(entry).unwrap_err();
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
        assert_reads(|entry| read_call(law(), &KEYED, entry), "table = 't'", &keyed);
        assert_reads(|entry| read_call(law(), &INTERVAL, entry), interval_base, &interval);
        assert_reads(|entry| read_call(law(), &COUNTED, entry), counted_base, &counted);
    }

    #[test]
    fn axiom_call_keeps_raw_names_fills_public_schemas_and_reads_flags() {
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
        assert_reads(axiom_call, "", &cases);
    }
}
