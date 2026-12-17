#![doc = "Compile-time table and column keys from a `schema.toml`."]

mod keys;

use proc_macro::TokenStream;
use quote::ToTokens;
use syn::{LitStr, parse_macro_input};

#[doc = "Generates `SCHEMA` and typed table and column keys from a schema file, inside a module of \
         the caller's. The path is relative to the calling package's `Cargo.toml`.\n\n\
         Tables of the `public` schema become modules such as `payments`, and tables of any other \
         schema nest under it, as in `billing::orders`. Each has a `TABLE` key and one uppercase \
         key per column. The keys hold the exact SQL names."]
#[proc_macro]
pub fn schema(input: TokenStream) -> TokenStream {
    let path = parse_macro_input!(input as LitStr);
    match keys::expand(&path) {
        Ok(keys) => keys.into_token_stream().into(),
        Err(error) => error.into_compile_error().into(),
    }
}
