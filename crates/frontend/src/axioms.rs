use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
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

#[doc = "A query law with the same table lookup rules as a `-- @law` directive."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LawCall(pub Call);

#[doc = "An input assumption in `[[axioms]]` format. Omitted schemas default to `public`."]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AxiomCall(pub Call);

impl<'de> Deserialize<'de> for LawCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = deserializer.deserialize_map(DeclarationVisitor(Form::Law))?;
        declared_call(Form::Law, entry).map(Self)
    }
}

impl<'de> Deserialize<'de> for AxiomCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entry = deserializer.deserialize_map(DeclarationVisitor(Form::Axiom))?;
        declared_call(Form::Axiom, entry).map(Self)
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

fn declared_call<E: de::Error>(form: Form, entry: toml::Table) -> Result<Call, E> {
    let (law, params) = declared_law(form, entry.get(KIND))?;
    read_call(form, law, &params, entry)
}

pub(crate) fn bind_axioms(
    calls: &[Call],
    catalog: &Catalog,
    session: &SessionSettings,
) -> Result<Vec<Claim>, FrontendError> {
    let host = SessionHost { catalog, session };
    let mut claims = Vec::with_capacity(calls.len());
    for call in calls {
        claims.extend(bind_axiom(call, &host).map_err(|error| law_error(error, None))?);
    }
    Ok(claims)
}

fn bind_axiom(call: &Call, host: &SessionHost<'_>) -> Result<Vec<Claim>, LawError> {
    let call = with_public_schemas(call.clone(), &params(call.law())?);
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
    match form {
        Form::Law => Ok(call),
        Form::Axiom => Ok(with_public_schemas(call, params)),
    }
}

fn with_public_schemas(call: Call, params: &Params) -> Call {
    let fields = call_fields(Form::Axiom, params).into_iter();
    fields.filter(|field| field.kind == FieldKind::Schema).fold(call, |call, field| {
        if call.get(field.name).is_some() {
            return call;
        }
        call.with(field.name, Value::Schema(SchemaName::public()))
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

    use super::{call_fields, declared_call, read_call};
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
        let read = |params| move |entry| read_call(Form::Axiom, law(), params, entry);
        assert_reads(read(&KEYED), "table = 't'", &keyed);
        assert_reads(read(&INTERVAL), interval_base, &interval);
        assert_reads(read(&COUNTED), counted_base, &counted);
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
        assert_reads(|entry| declared_call(Form::Axiom, entry), "", &cases);
    }
}
