use std::fs;
use std::io;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, GenericArgument, ImplItemFn, Item, ItemFn, ItemImpl, ItemMod, ItemTrait, Meta,
    PathArguments, ReturnType, Signature, TraitItemFn, Type, TypeParamBound, Visibility,
};

use crate::git::Diff;

const LIBRARY_CRATES: &[&str] = &[
    "crates/ir/src/",
    "crates/laws/src/",
    "crates/frontend/src/",
    "crates/solver/src/",
    "crates/sqlws-rs/src/",
];

pub(crate) fn check(diff: &Diff, violations: &mut Vec<String>) -> io::Result<()> {
    for path in diff.files.iter().filter(|path| is_library_source(path)) {
        let text =
            fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
        let file = syn::parse_file(&text)
            .map_err(|e| io::Error::other(format!("{path}: parse failed: {e}")))?;
        let mut checker = ErrorChecker { path, violations, in_public_trait: false };
        checker.visit_file(&file);
    }
    Ok(())
}

fn is_library_source(path: &str) -> bool {
    LIBRARY_CRATES.iter().any(|prefix| path.starts_with(prefix))
        && path.strip_suffix(".rs").is_some()
        && !path.ends_with("/tests.rs")
        && !path.contains("/tests/")
        && !path.contains("/test_support")
}

struct ErrorChecker<'a> {
    path: &'a str,
    violations: &'a mut Vec<String>,
    in_public_trait: bool,
}

impl<'ast> Visit<'ast> for ErrorChecker<'_> {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        if matches!(item.vis, Visibility::Public(_)) {
            self.check_signature(&item.sig);
        }
        visit::visit_item_fn(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast ImplItemFn) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        if matches!(item.vis, Visibility::Public(_)) {
            self.check_signature(&item.sig);
        }
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast ItemTrait) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        let prev = self.in_public_trait;
        self.in_public_trait = matches!(item.vis, Visibility::Public(_));
        visit::visit_item_trait(self, item);
        self.in_public_trait = prev;
    }

    fn visit_trait_item_fn(&mut self, item: &'ast TraitItemFn) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        if self.in_public_trait {
            self.check_signature(&item.sig);
        }
        visit::visit_trait_item_fn(self, item);
    }

    fn visit_item(&mut self, item: &'ast Item) {
        if item_has_cfg_test(item) {
            return;
        }
        visit::visit_item(self, item);
    }
}

impl ErrorChecker<'_> {
    fn check_signature(&mut self, sig: &Signature) {
        let ReturnType::Type(_, ret_ty) = &sig.output else {
            return;
        };
        if let Some(bad) = untyped_result_error(ret_ty) {
            let span: Span = ret_ty.span();
            self.violations.push(format!(
                "{}:{}: public library function `{}` returns `{bad}` error; use a typed thiserror enum",
                self.path,
                span.start().line,
                sig.ident
            ));
        }
    }
}

fn untyped_result_error(ty: &Type) -> Option<&'static str> {
    let Type::Path(type_path) = peel_parens(ty) else {
        return None;
    };
    let last = type_path.path.segments.last()?;
    if last.ident != "Result" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    let mut type_args = args.args.iter().filter_map(|arg| match arg {
        GenericArgument::Type(inner) => Some(inner),
        GenericArgument::Lifetime(_)
        | GenericArgument::Const(_)
        | GenericArgument::AssocType(_)
        | GenericArgument::AssocConst(_)
        | GenericArgument::Constraint(_)
        | _ => None,
    });
    let _ok = type_args.next()?;
    let err_ty = type_args.next()?;
    classify_untyped_error(err_ty)
}

fn classify_untyped_error(ty: &Type) -> Option<&'static str> {
    match peel_parens(ty) {
        Type::Path(path) => classify_path_error(path),
        Type::Reference(reference) => {
            matches!(peel_parens(&reference.elem), Type::Path(p) if p.path.is_ident("str"))
                .then_some("&str")
        }
        Type::TraitObject(obj) => has_error_bound(&obj.bounds).then_some("dyn Error"),
        Type::Array(_)
        | Type::BareFn(_)
        | Type::Group(_)
        | Type::ImplTrait(_)
        | Type::Infer(_)
        | Type::Macro(_)
        | Type::Never(_)
        | Type::Paren(_)
        | Type::Ptr(_)
        | Type::Slice(_)
        | Type::Tuple(_)
        | Type::Verbatim(_)
        | _ => None,
    }
}

fn classify_path_error(path: &syn::TypePath) -> Option<&'static str> {
    let last = path.path.segments.last()?;
    if last.ident == "String" {
        return Some("String");
    }
    if last.ident == "Box"
        && let PathArguments::AngleBracketed(args) = &last.arguments
    {
        for arg in &args.args {
            if let GenericArgument::Type(inner) = arg
                && let Type::TraitObject(obj) = peel_parens(inner)
                && has_error_bound(&obj.bounds)
            {
                return Some("Box<dyn Error>");
            }
        }
    }
    None
}

fn has_error_bound(bounds: &syn::punctuated::Punctuated<TypeParamBound, syn::Token![+]>) -> bool {
    bounds.iter().any(|bound| match bound {
        TypeParamBound::Trait(trait_bound) => {
            trait_bound.path.segments.last().is_some_and(|seg| seg.ident == "Error")
        }
        TypeParamBound::Lifetime(_)
        | TypeParamBound::PreciseCapture(_)
        | TypeParamBound::Verbatim(_)
        | _ => false,
    })
}

fn peel_parens(mut ty: &Type) -> &Type {
    while let Type::Paren(paren) = ty {
        ty = &paren.elem;
    }
    ty
}

fn item_has_cfg_test(item: &Item) -> bool {
    let attrs = match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        Item::Verbatim(_) | _ => return false,
    };
    has_cfg_test(attrs)
}

pub(crate) fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("test") {
            return true;
        }
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let Ok(meta) = attr.parse_args::<Meta>() else {
            return false;
        };
        meta_is_test(&meta)
    })
}

fn meta_is_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") => {
            let Ok(nested) = list.parse_args_with(
                syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
            ) else {
                return false;
            };
            nested.iter().any(meta_is_test)
        }
        Meta::List(_) | Meta::NameValue(_) => false,
    }
}
