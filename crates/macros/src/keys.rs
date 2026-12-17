use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{env, fmt, fs, io};

use quote::{ToTokens, quote};
use sqlws_frontend::{FrontendError, SchemaSpec, parse_schema_toml};
use syn::parse::ParseStream;
use syn::{Ident, LitStr, Token};

const MANIFEST_DIR: &str = "CARGO_MANIFEST_DIR";
const PUBLIC: &str = "public";
const TABLE: &str = "TABLE";
const FALLBACK: &str = "rename it, or load the file with `Verifier::from_toml(include_str!(..))` \
                        and use string names";

#[derive(Debug)]
enum KeyError {
    ManifestDir(env::VarError),
    Read { path: String, source: io::Error },
    Schema { location: String, source: Box<FrontendError> },
    InvalidName { sql: String, rust: String },
    Collision { first: String, second: String, rust: String },
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ManifestDir(source) => {
                write!(f, "cannot resolve the schema path from {MANIFEST_DIR}: {source}")
            }
            Self::Read { path, source } => write!(f, "cannot read schema `{path}`: {source}"),
            Self::Schema { location, source } => {
                write!(f, "invalid schema `{location}`: {source}")
            }
            Self::InvalidName { sql, rust } => {
                write!(f, "{sql} gives `{rust}`, which is not a Rust identifier; {FALLBACK}")
            }
            Self::Collision { first, second, rust } => {
                write!(f, "{first} and {second} both give the Rust name `{rust}`; {FALLBACK}")
            }
        }
    }
}

pub(crate) fn expand(input: ParseStream<'_>) -> syn::Result<impl ToTokens + use<>> {
    let library: syn::Path = input.parse()?;
    input.parse::<Token![,]>()?;
    let path: LitStr = input.parse()?;
    SchemaFile::load(&path.value())
        .and_then(|file| file.keys(&library))
        .map_err(|error| syn::Error::new_spanned(path, error))
}

#[derive(Debug)]
struct SchemaFile {
    path: String,
    spec: SchemaSpec,
}

impl SchemaFile {
    fn load(relative: &str) -> Result<Self, KeyError> {
        let root = env::var(MANIFEST_DIR).map_err(KeyError::ManifestDir)?;
        let path = Path::new(&root).join(relative).display().to_string();
        match fs::read_to_string(&path) {
            Ok(toml) => Self::parse(path, &toml),
            Err(source) => Err(KeyError::Read { path, source }),
        }
    }

    fn parse(path: String, toml: &str) -> Result<Self, KeyError> {
        match parse_schema_toml(toml) {
            Ok(spec) => Ok(Self { path, spec }),
            Err(source) => {
                let position = source.span().map(|span| position(toml, span.offset));
                let location = format!("{path}{}", position.unwrap_or_default());
                Err(KeyError::Schema { location, source: Box::new(source) })
            }
        }
    }

    fn keys(&self, library: &syn::Path) -> Result<impl ToTokens + use<>, KeyError> {
        let path = &self.path;
        let mut modules = RustNames::default();
        let public_tables = self.tables(library, PUBLIC, &mut modules)?;
        let mut schemas = Vec::new();
        for schema in self.other_schemas() {
            let module = modules.claim(schema.to_lowercase(), format!("schema `{schema}`"))?;
            let tables = self.tables(library, schema, &mut RustNames::default())?;
            schemas.push(quote! {
                pub mod #module {
                    use super::Inputs;

                    #tables
                }
            });
        }
        Ok(quote! {
            #[derive(Debug, Clone, Copy)]
            pub struct Inputs;

            pub const SCHEMA: #library::Schema<'static, Inputs> =
                #library::Schema::generated(::core::include_str!(#path));

            #public_tables
            #(#schemas)*
        })
    }

    fn other_schemas(&self) -> BTreeSet<&str> {
        let tables = self.spec.catalog().tables.keys();
        tables.map(|table| table.schema().as_str()).filter(|schema| *schema != PUBLIC).collect()
    }

    fn tables(
        &self,
        library: &syn::Path,
        schema: &str,
        modules: &mut RustNames,
    ) -> Result<impl ToTokens + use<>, KeyError> {
        let mut items = Vec::new();
        for (table, definition) in &self.spec.catalog().tables {
            if table.schema().as_str() != schema {
                continue;
            }
            let relation = table.name().as_str();
            let module = modules.claim(relation.to_lowercase(), format!("table `{table}`"))?;
            let columns: Vec<_> =
                definition.columns.iter().map(|column| column.name.as_str()).collect();
            let constants = column_constants(&table.to_string(), &columns)?;
            items.push(table_module(library, &module, (schema, relation), &constants, &columns));
        }
        Ok(quote!(#(#items)*))
    }
}

fn position(text: &str, offset: usize) -> String {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    format!(":{line}:{column}")
}

fn column_constants(table: &str, columns: &[&str]) -> Result<Vec<Ident>, KeyError> {
    let mut constants = RustNames::default();
    constants.claim(TABLE.to_owned(), format!("the key of table `{table}`"))?;
    let claim = |column: &&str| {
        constants.claim(column.to_uppercase(), format!("column `{column}` of table `{table}`"))
    };
    columns.iter().map(claim).collect()
}

fn table_module(
    library: &syn::Path,
    module: &Ident,
    (schema, relation): (&str, &str),
    constants: &[Ident],
    columns: &[&str],
) -> impl ToTokens + use<> {
    quote! {
        pub mod #module {
            #[derive(Debug, Clone, Copy)]
            pub struct Table;

            pub const TABLE: Table = Table;

            impl #library::Table<super::Inputs> for Table {
                fn relation(
                    self,
                ) -> (::core::option::Option<#library::SchemaName>, #library::RelationName) {
                    (
                        ::core::option::Option::Some(#library::SchemaName::new(#schema)),
                        #library::RelationName::new(#relation),
                    )
                }
            }

            #[derive(Debug, Clone, Copy)]
            pub struct Column(&'static str);

            impl #library::InputColumn<super::Inputs, Table> for Column {
                fn name(self) -> #library::ColumnName {
                    #library::ColumnName::new(self.0)
                }
            }

            #(pub const #constants: Column = Column(#columns);)*
        }
    }
}

#[derive(Debug, Default)]
struct RustNames {
    owners: BTreeMap<String, String>,
}

impl RustNames {
    fn claim(&mut self, rust: String, sql: String) -> Result<Ident, KeyError> {
        let Some(ident) = identifier(&rust) else {
            return Err(KeyError::InvalidName { sql, rust });
        };
        match self.owners.entry(rust) {
            Entry::Vacant(entry) => {
                entry.insert(sql);
                Ok(ident)
            }
            Entry::Occupied(entry) => Err(KeyError::Collision {
                first: entry.get().clone(),
                second: sql,
                rust: entry.key().clone(),
            }),
        }
    }
}

fn identifier(name: &str) -> Option<Ident> {
    let is_word = name.chars().all(|ch| ch == '_' || ch.is_alphanumeric());
    if !is_word || name.starts_with(char::is_numeric) {
        return None;
    }
    syn::parse_str(name).ok()
}

#[cfg(test)]
mod tests {
    use quote::{ToTokens, quote};

    use super::{FALLBACK, SchemaFile};

    fn keys(toml: &str) -> Result<String, String> {
        let file = SchemaFile::parse("schema.toml".to_owned(), toml);
        let library = syn::parse_quote!(::checks);
        let keys = file.and_then(|file| file.keys(&library).map(|keys| keys.to_token_stream()));
        keys.map(|keys| keys.to_string()).map_err(|error| error.to_string())
    }

    fn table(schema: &str, name: &str, columns: &[&str]) -> String {
        let column = |name: &&str| format!("{{ name = {name:?}, type = \"int\" }}");
        let columns: Vec<_> = columns.iter().map(column).collect();
        let columns = columns.join(", ");
        format!("[[tables]]\nschema = {schema:?}\nname = {name:?}\ncolumns = [{columns}]\n")
    }

    #[test]
    fn keys_hold_exact_sql_names_and_the_schema_of_their_table() {
        let tables = [
            table("public", "Orders", &["Order_Id", "amount"]),
            table("billing", "orders", &["amount"]),
        ];
        let keys = keys(&tables.concat()).unwrap();
        let (public, billing) = keys.split_once("pub mod billing").unwrap();
        for (part, expected) in [
            (public, quote!(::core::include_str!("schema.toml"))),
            (public, quote!(pub mod orders)),
            (public, quote!(::checks::Schema::generated)),
            (public, quote!(impl ::checks::Table<super::Inputs> for Table)),
            (public, quote!(::checks::SchemaName::new("public"))),
            (public, quote!(::checks::RelationName::new("Orders"))),
            (
                public,
                quote!(
                    pub const ORDER_ID: Column = Column("Order_Id");
                ),
            ),
            (
                public,
                quote!(
                    pub const AMOUNT: Column = Column("amount");
                ),
            ),
            (billing, quote!(pub mod orders)),
            (billing, quote!(::checks::SchemaName::new("billing"))),
            (billing, quote!(::checks::RelationName::new("orders"))),
            (
                billing,
                quote!(
                    pub const AMOUNT: Column = Column("amount");
                ),
            ),
        ] {
            assert!(part.contains(&expected.to_string()), "{expected}\n{part}");
        }
        assert!(!billing.contains("ORDER_ID"), "{billing}");
    }

    #[test]
    fn renaming_a_column_replaces_its_key() {
        let before = keys(&table("public", "payments", &["order_id"])).unwrap();
        let after = keys(&table("public", "payments", &["order_ref"])).unwrap();
        for (keys, present, absent) in
            [(before, "ORDER_ID", "ORDER_REF"), (after, "ORDER_REF", "ORDER_ID")]
        {
            assert!(keys.contains(present) && !keys.contains(absent), "{keys}");
        }
    }

    #[test]
    fn names_without_their_own_rust_name_are_refused() {
        let public = |name, columns| table("public", name, columns);
        let cases = [
            (
                public("match", &["id"]),
                "table `public.match` gives `match`, which is not a Rust identifier",
            ),
            (
                public("order items", &["id"]),
                "table `public.\"order items\"` gives `order items`, which is not a Rust identifier",
            ),
            (
                public("codes", &["2fa"]),
                "column `2fa` of table `public.codes` gives `2FA`, which is not a Rust identifier",
            ),
            (
                table("super", "codes", &["id"]),
                "schema `super` gives `super`, which is not a Rust identifier",
            ),
            (
                public("codes", &["id", "ID"]),
                "column `id` of table `public.codes` and column `ID` of table `public.codes` both \
                 give the Rust name `ID`",
            ),
            (
                public("codes", &["table"]),
                "the key of table `public.codes` and column `table` of table `public.codes` both \
                 give the Rust name `TABLE`",
            ),
            (
                public("orders", &["id"]) + &public("Orders", &["id"]),
                "table `public.\"Orders\"` and table `public.orders` both give the Rust name \
                 `orders`",
            ),
            (
                public("billing", &["id"]) + &table("billing", "orders", &["id"]),
                "table `public.billing` and schema `billing` both give the Rust name `billing`",
            ),
        ];
        for (toml, expected) in cases {
            assert_eq!(keys(&toml), Err(format!("{expected}; {FALLBACK}")), "{toml}");
        }
    }

    #[test]
    fn unusable_files_are_reported_with_their_path_and_position() {
        let cases = [
            ("tables = []", "invalid schema `schema.toml`: schema must define at least one table"),
            (
                "max_bound = 2\n[[tables]]\nnme = \"t\"",
                "invalid schema `schema.toml:3:1`: TOML parse error: unknown field `nme`",
            ),
        ];
        for (toml, expected) in cases {
            let error = keys(toml).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
        let error = SchemaFile::load("missing.toml").unwrap_err().to_string();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("missing.toml");
        let expected = format!("cannot read schema `{}`: ", path.display());
        assert!(error.starts_with(&expected), "{error}");
    }
}
