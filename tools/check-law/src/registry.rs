use std::collections::BTreeSet;
use std::io;

use syn::{Expr, File, GenericArgument, Item, Path, PathArguments, Type, Visibility};

use crate::git::Diff;
use crate::source::{Sources, law_module, parse};
use crate::{LAWS, REGISTRY};

struct Registry {
    file: File,
    entries: Vec<Expr>,
}

impl Registry {
    fn read(mut file: File) -> io::Result<Self> {
        for item in &mut file.items {
            let Item::Const(item) = item else { continue };
            if item.ident != "REGISTRY" {
                continue;
            }
            let Expr::Reference(reference) = item.expr.as_mut() else { break };
            let Expr::Array(array) = reference.expr.as_mut() else { break };
            let entries = std::mem::take(&mut array.elems).into_iter().collect();
            return Ok(Self { file, entries });
        }
        Err(io::Error::other(format!("{REGISTRY}: expected REGISTRY to be a slice of laws")))
    }

    fn modules(&self) -> BTreeSet<String> {
        let declarations = self.file.items.iter().filter_map(|item| {
            let Item::Mod(module) = item else { return None };
            Some(module.ident.to_string())
        });
        declarations.chain(self.entries.iter().filter_map(entry_name)).collect()
    }

    fn remove_law(&mut self, name: &str, base: &Self) -> bool {
        let count = self.file.items.len();
        self.file.items.retain(|item| !is_declaration(item, name));
        if self.file.items.len() + 1 != count {
            return false;
        }
        let count = self.entries.len();
        let previous_options = base.entries.iter().find_map(option_types);
        self.entries.retain(|entry| {
            let Some(options) = option_types(entry) else { return true };
            let matches = entry_name(entry).as_deref() == Some(name)
                && previous_options.as_ref().is_none_or(|old| *old == options);
            !matches
        });
        self.entries.len() + 1 == count
    }
}

fn is_declaration(item: &Item, name: &str) -> bool {
    matches!(item, Item::Mod(module)
        if module.ident == name && module.content.is_none() && module.attrs.is_empty()
            && module.unsafety.is_none() && matches!(module.vis, Visibility::Inherited))
}

fn type_module(path: &Path) -> Option<String> {
    let first = path.segments.first()?;
    if path.segments.len() == 2 && path.segments.iter().all(|s| s.arguments.is_none()) {
        return Some(first.ident.to_string());
    }
    let PathArguments::AngleBracketed(args) = &first.arguments else { return None };
    if path.segments.len() != 1 || args.args.len() != 1 {
        return None;
    }
    let GenericArgument::Type(Type::Path(inner)) = args.args.first()? else { return None };
    type_module(&inner.path)
}

fn entry_name(expr: &Expr) -> Option<String> {
    let Expr::Call(call) = expr else { return None };
    let Expr::Path(callee) = call.func.as_ref() else { return None };
    let method = callee.path.segments.last()?;
    if callee.path.segments.len() != 2
        || callee.path.segments.first()?.ident != "LawDef"
        || method.ident != "of"
    {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &method.arguments else { return None };
    if args.args.len() != 1 {
        return None;
    }
    let GenericArgument::Type(Type::Path(law)) = args.args.first()? else { return None };
    type_module(&law.path)
}

fn option_types(entry: &Expr) -> Option<Vec<&syn::Ident>> {
    let Expr::Call(call) = entry else { return None };
    if !call.attrs.is_empty() || call.args.is_empty() {
        return None;
    }
    call.args
        .iter()
        .map(|arg| {
            let Expr::Path(path) = arg else { return None };
            let segments = &path.path.segments;
            if !path.attrs.is_empty()
                || path.qself.is_some()
                || segments.len() != 2
                || !segments.iter().all(|s| s.arguments.is_none())
            {
                return None;
            }
            Some(&segments.first()?.ident)
        })
        .collect()
}

fn selected_law(
    diff: &Diff,
    sources: &Sources,
    old: &Registry,
    current: &Registry,
    requested: &str,
) -> io::Result<Option<String>> {
    let added =
        diff.added().filter(|path| sources.files.contains_key(*path)).filter_map(law_module);
    let mut names: BTreeSet<_> = current.modules().difference(&old.modules()).cloned().collect();
    names.extend(added.map(str::to_owned));
    if !requested.is_empty() {
        names.insert(requested.to_owned());
    }
    if names.len() > 1 {
        return Err(io::Error::other(format!(
            "{REGISTRY}: expected one law per PR, found {}. \
             Split the changes or specify the immediate parent branch as the base.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    if names.is_empty() && current.entries.len() > old.entries.len() {
        return Err(io::Error::other(format!(
            "{REGISTRY}: each new entry requires its own law module"
        )));
    }
    Ok(names.pop_first())
}

pub(crate) fn check(
    diff: &Diff,
    sources: &Sources,
    requested: &str,
    violations: &mut Vec<String>,
) -> io::Result<Option<String>> {
    let old = Registry::read(parse(REGISTRY, &diff.before(REGISTRY)?)?)?;
    let mut current = Registry::read(sources.registry()?.clone())?;
    let Some(name) = selected_law(diff, sources, &old, &current, requested)? else {
        return Ok(None);
    };
    let path = format!("{LAWS}/{name}.rs");
    if !diff.files.contains(&path) {
        violations.push(format!("{path}: missing law module for `{name}`"));
    }
    if !old.modules().contains(&name) && !current.remove_law(&name, &old) {
        violations.push(format!(
            "{REGISTRY}: add only `mod {name};` and one matching LawDef::of entry for `{name}`"
        ));
    }
    if current.file != old.file || current.entries != old.entries {
        violations.push(format!(
            "{REGISTRY}: keep existing registrations unchanged. Move shared changes into a prerequisite PR."
        ));
    }
    Ok(Some(name))
}
