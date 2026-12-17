use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;

use syn::punctuated::Punctuated;
use syn::{Attribute, File, ImplItem, Item, Meta, Token};

use crate::git::Diff;
use crate::{LAWS, REGISTRY};

pub(crate) struct Sources {
    pub(crate) files: BTreeMap<String, File>,
    test_roots: BTreeSet<String>,
}

impl Sources {
    pub(crate) fn read(diff: &Diff) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let mut test_roots = BTreeSet::new();
        for path in diff.files.iter().filter(|path| is_source(path)) {
            let text =
                fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
            let file = production(path, &text, &mut test_roots)?;
            files.insert(path.clone(), file);
        }
        files.retain(|path, _| !under_test_root(&test_roots, path));
        Ok(Self { files, test_roots })
    }

    pub(crate) fn registry(&self) -> io::Result<&File> {
        self.files.get(REGISTRY).ok_or_else(|| io::Error::other(format!("missing {REGISTRY}")))
    }

    pub(crate) fn test_only_change(&self, diff: &Diff, path: &str) -> io::Result<bool> {
        if under_test_root(&self.test_roots, path) {
            return Ok(true);
        }
        let Some(current) = self.files.get(path) else { return Ok(false) };
        let previous = diff.before(path)?;
        Ok(&parse(path, &previous)? == current)
    }
}

fn is_source(path: &str) -> bool {
    let Some(name) = path.strip_prefix("crates/") else { return false };
    let Some((_, tail)) = name.split_once('/') else { return false };
    path.strip_suffix(".rs").is_some() && (tail.starts_with("src/") || is_generator(path))
}

fn is_generator(path: &str) -> bool {
    let Some(file) = path.strip_prefix("crates/solver/tests/integration/") else { return false };
    file.starts_with("fuzz/gen/")
        || matches!(file, "law_checks/duck.rs" | "law_checks/sampled.rs" | "fuzz/sample.rs")
}

pub(crate) fn law_module(path: &str) -> Option<&str> {
    let name = path.strip_prefix(LAWS)?.strip_prefix('/')?.strip_suffix(".rs")?;
    (name != "mod" && !name.contains('/')).then_some(name)
}

fn under_test_root(roots: &BTreeSet<String>, path: &str) -> bool {
    let mut name = path.strip_suffix(".rs").unwrap_or(path);
    loop {
        if roots.contains(name) {
            return true;
        }
        let Some((parent, _)) = name.rsplit_once('/') else { return false };
        name = parent;
    }
}

fn requires_test(meta: &Meta) -> bool {
    if meta.path().is_ident("test") {
        return true;
    }
    let Meta::List(list) = meta else { return false };
    list.path.is_ident("all")
        && list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .is_ok_and(|parts| parts.iter().any(requires_test))
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || attr.path().is_ident("cfg")
                && attr.parse_args::<Meta>().is_ok_and(|m| requires_test(&m))
    })
}

fn attrs(item: &Item) -> &[Attribute] {
    let (Item::Const(syn::ItemConst { attrs, .. })
    | Item::Enum(syn::ItemEnum { attrs, .. })
    | Item::ExternCrate(syn::ItemExternCrate { attrs, .. })
    | Item::Fn(syn::ItemFn { attrs, .. })
    | Item::ForeignMod(syn::ItemForeignMod { attrs, .. })
    | Item::Impl(syn::ItemImpl { attrs, .. })
    | Item::Macro(syn::ItemMacro { attrs, .. })
    | Item::Mod(syn::ItemMod { attrs, .. })
    | Item::Static(syn::ItemStatic { attrs, .. })
    | Item::Struct(syn::ItemStruct { attrs, .. })
    | Item::Trait(syn::ItemTrait { attrs, .. })
    | Item::TraitAlias(syn::ItemTraitAlias { attrs, .. })
    | Item::Type(syn::ItemType { attrs, .. })
    | Item::Union(syn::ItemUnion { attrs, .. })
    | Item::Use(syn::ItemUse { attrs, .. })) = item
    else {
        return &[];
    };
    attrs
}

fn impl_attrs(item: &ImplItem) -> &[Attribute] {
    let (ImplItem::Const(syn::ImplItemConst { attrs, .. })
    | ImplItem::Fn(syn::ImplItemFn { attrs, .. })
    | ImplItem::Macro(syn::ImplItemMacro { attrs, .. })
    | ImplItem::Type(syn::ImplItemType { attrs, .. })) = item
    else {
        return &[];
    };
    attrs
}

fn filter(items: &mut Vec<Item>, parent: &str, roots: &mut BTreeSet<String>) {
    items.retain_mut(|item| {
        let gated = test_only(attrs(item));
        if let Item::Mod(module) = item {
            let path = format!("{parent}/{}", module.ident);
            if let Some((_, children)) = &mut module.content {
                filter(children, &path, roots);
            } else if gated {
                roots.insert(path);
            }
        }
        if let Item::Impl(block) = item {
            block.items.retain(|child| !test_only(impl_attrs(child)));
        }
        !gated
    });
}

pub(crate) fn parse(path: &str, text: &str) -> io::Result<File> {
    production(path, text, &mut BTreeSet::new())
}

fn production(path: &str, text: &str, roots: &mut BTreeSet<String>) -> io::Result<File> {
    let mut file = syn::parse_file(text).map_err(|e| {
        io::Error::other(format!("{path}:{}: cannot parse Rust. {e}", e.span().start().line))
    })?;
    if is_generator(path) {
        return Ok(file);
    }
    let stem = path.trim_end_matches(".rs");
    let directory = match stem.rsplit_once('/') {
        Some((dir, "lib" | "main" | "mod")) => dir,
        _ => stem,
    };
    if test_only(&file.attrs) {
        file.items.clear();
        file.attrs.clear();
    }
    filter(&mut file.items, directory, roots);
    Ok(file)
}
