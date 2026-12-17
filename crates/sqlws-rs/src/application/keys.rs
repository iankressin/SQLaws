use std::marker::PhantomData;

use serde::{Deserialize, Serialize};
use sqlws_frontend::application::{Call, Value};
use sqlws_ir::{ColumnName, RelationName, SchemaName, TableName};

use super::Query;

#[derive(Clone, Copy, Debug)]
pub struct SqlNames;

#[derive(Clone, Copy, Debug)]
pub struct SqlRow;

pub trait Table<Inputs> {
    fn relation(self) -> (Option<SchemaName>, RelationName);
}

impl Table<SqlNames> for &str {
    fn relation(self) -> (Option<SchemaName>, RelationName) {
        (None, RelationName::new(self))
    }
}

impl Table<SqlNames> for TableName {
    fn relation(self) -> (Option<SchemaName>, RelationName) {
        (Some(self.schema().clone()), self.name().clone())
    }
}

pub trait InputColumn<Inputs, T: Table<Inputs>> {
    fn name(self) -> ColumnName;
}

impl<T: Table<SqlNames>> InputColumn<SqlNames, T> for &str {
    fn name(self) -> ColumnName {
        ColumnName::new(self)
    }
}

pub(super) fn with_table<I>(call: Call, table: impl Table<I>, names: (&str, &str)) -> Call {
    let (schema, relation) = table.relation();
    let call = call.with(names.0, Value::Table(relation));
    match schema {
        Some(schema) => call.with(names.1, Value::Schema(schema)),
        None => call,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub field: String,
    pub column: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
}

#[derive(Debug)]
pub struct Field<'a, R> {
    name: &'a str,
    column: &'a str,
    row: PhantomData<fn(R) -> R>,
}

impl<R> Copy for Field<'_, R> {}

impl<R> Clone for Field<'_, R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Field<'_, R> {
    pub(super) fn mapping(self) -> Mapping {
        Mapping { field: self.name.to_owned(), column: self.column.to_owned(), position: None }
    }
}

pub mod sql {
    use super::{Field, PhantomData, SqlRow};

    pub use sqlws_ir::TableName;

    #[must_use]
    pub const fn column(name: &str) -> Field<'_, SqlRow> {
        Field { name, column: name, row: PhantomData }
    }
}

#[doc(hidden)]
#[derive(Debug)]
pub struct RowType<R>(PhantomData<fn() -> R>);

impl<R> RowType<R> {
    #[must_use]
    pub const fn of(_: &impl Query<Row = R>) -> Self {
        Self(PhantomData)
    }

    #[must_use]
    pub const fn named() -> Self {
        Self(PhantomData)
    }

    #[must_use]
    pub const fn field<V: ?Sized>(
        &self,
        field: &'static str,
        column: &'static str,
        _: fn(&R) -> &V,
    ) -> Field<'static, R> {
        Field { name: field, column, row: PhantomData }
    }
}

pub trait Projection {
    type Row;

    fn fields(&self) -> Vec<Field<'static, Self::Row>>;
}

#[doc = r#"Select fields on the query's Rust row. Use `field => "alias"` for renamed SQL outputs.

```
use sqlws_rs::{Law, SqlNames, fields, laws::unique};

struct Order { id: i64 }
let row = fields!(Order { id => "order_id" });
let law: Law<SqlNames, Order> = unique(row.id);
```

```compile_fail
struct Order { id: i64 }
let row = sqlws_rs::fields!(Order { order_id });
```

```compile_fail
struct Order { id: i64 }
struct Customer { id: i64 }
let order = sqlws_rs::fields!(Order { id });
let customer = sqlws_rs::fields!(Customer { id });
let _: [sqlws_rs::Law<sqlws_rs::SqlNames, Order>; 2] = [
    sqlws_rs::laws::unique(order.id),
    sqlws_rs::laws::unique(customer.id),
];
```
"#]
#[macro_export]
macro_rules! fields {
    (&$query:expr, $($field:ident $(=> $alias:literal)?),+ $(,)?) => {
        $crate::fields!(@build $crate::RowType::of(&$query), $($field $(=> $alias)?),+)
    };
    ($row:path { $($field:ident $(=> $alias:literal)?),+ $(,)? }) => {
        $crate::fields!(@build $crate::RowType::<$row>::named(), $($field $(=> $alias)?),+)
    };
    (@column $field:ident) => {
        stringify!($field).strip_prefix("r#").unwrap_or(stringify!($field))
    };
    (@column $field:ident $alias:literal) => { $alias };
    (@build $ty:expr, $($field:ident $(=> $alias:literal)?),+) => {{
        #[derive(Debug)]
        struct Fields<R> {
            $($field: $crate::Field<'static, R>),+
        }

        impl<R> $crate::Projection for Fields<R> {
            type Row = R;

            fn fields(&self) -> Vec<$crate::Field<'static, R>> {
                vec![$(self.$field),+]
            }
        }

        let ty = $ty;
        Fields {
            $($field: ty.field(
                stringify!($field),
                $crate::fields!(@column $field $($alias)?),
                |row| &row.$field,
            )),+
        }
    }};
}
