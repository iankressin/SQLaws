use std::collections::BTreeMap;
use std::fs;
use std::io;

use proc_macro2::Span;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, Meta, Token};

use crate::git::Diff;

pub(crate) fn check(
    diff: &Diff,
    allowed: &BTreeMap<(String, String), usize>,
    violations: &mut Vec<String>,
) -> io::Result<()> {
    let mut found: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for path in diff.files.iter().filter(|path| is_rust_source(path)) {
        let text =
            fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
        let file = syn::parse_file(&text)
            .map_err(|e| io::Error::other(format!("{path}: parse failed: {e}")))?;
        let mut collector = ExpectCollector::default();
        collector.visit_file(&file);
        for (lint, line) in collector.found {
            found.entry((path.clone(), lint)).or_default().push(line);
        }
    }
    compare_inventory(&found, allowed, violations);
    Ok(())
}

fn is_rust_source(path: &str) -> bool {
    (path.starts_with("crates/") || path.starts_with("tools/"))
        && path.strip_suffix(".rs").is_some()
}

fn compare_inventory(
    found: &BTreeMap<(String, String), Vec<usize>>,
    allowed: &BTreeMap<(String, String), usize>,
    violations: &mut Vec<String>,
) {
    for ((path, lint), lines) in found {
        let permitted = allowed.get(&(path.clone(), lint.clone())).copied().unwrap_or(0);
        if lines.len() > permitted {
            let line = lines.get(permitted).copied().unwrap_or(1);
            violations.push(format!(
                "{path}:{line}: unapproved `#[expect({lint})]` (found {}, allowed {permitted}); fix the underlying lint or record it under [workspace.metadata.policy].allowed-expects in Cargo.toml",
                lines.len()
            ));
        }
    }
    for ((path, lint), &permitted) in allowed {
        let actual = found.get(&(path.clone(), lint.clone())).map_or(0, Vec::len);
        if actual < permitted {
            violations.push(format!(
                "Cargo.toml: stale allowed-expects entry for {path} ({lint}): allowed {permitted}, found {actual}"
            ));
        }
    }
}

#[derive(Default)]
struct ExpectCollector {
    found: Vec<(String, usize)>,
}

impl<'ast> Visit<'ast> for ExpectCollector {
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        let span: Span = attr.span();
        let line = span.start().line;
        if attr.path().is_ident("expect") {
            collect_expect_lints(attr, line, &mut self.found);
        } else if attr.path().is_ident("cfg_attr") {
            collect_cfg_attr_expects(attr, line, &mut self.found);
        }
        visit::visit_attribute(self, attr);
    }
}

fn collect_cfg_attr_expects(attr: &Attribute, line: usize, out: &mut Vec<(String, usize)>) {
    let Ok(nested) = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        return;
    };
    for meta in nested.into_iter().skip(1) {
        if let Meta::List(list) = meta
            && list.path.is_ident("expect")
        {
            collect_meta_list_lints(&list, line, out);
        }
    }
}

fn collect_expect_lints(attr: &Attribute, line: usize, out: &mut Vec<(String, usize)>) {
    let Ok(nested) = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        out.push(("<unparsed>".to_owned(), line));
        return;
    };
    push_lint_metas(nested, line, out);
}

fn collect_meta_list_lints(list: &syn::MetaList, line: usize, out: &mut Vec<(String, usize)>) {
    let Ok(nested) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        out.push(("<unparsed>".to_owned(), line));
        return;
    };
    push_lint_metas(nested, line, out);
}

fn push_lint_metas(
    nested: Punctuated<Meta, Token![,]>,
    line: usize,
    out: &mut Vec<(String, usize)>,
) {
    for meta in nested {
        match meta {
            Meta::NameValue(nv) if nv.path.is_ident("reason") => {}
            Meta::Path(path) => out.push((format_path(&path), line)),
            Meta::List(list) => out.push((format_path(&list.path), line)),
            Meta::NameValue(nv) => out.push((format_path(&nv.path), line)),
        }
    }
}

fn format_path(path: &syn::Path) -> String {
    path.segments.iter().map(|seg| seg.ident.to_string()).collect::<Vec<_>>().join("::")
}
