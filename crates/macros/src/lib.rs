#![doc = "Compile-time table and column keys from a `schema.toml`."]

mod keys;

use proc_macro::TokenStream;
use quote::ToTokens;
use syn::parse_macro_input;

#[doc(hidden)]
#[proc_macro]
pub fn schema(input: TokenStream) -> TokenStream {
    let keys = parse_macro_input!(input with keys::expand);
    keys.into_token_stream().into()
}
