use std::collections::BTreeSet;
use std::fs;
use std::io;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{ExprMatch, ItemImpl, ItemMod, ItemUse, Pat, UseTree};

use crate::errors::has_cfg_test;
use crate::git::Diff;

const REL_VARIANTS: &[&str] =
    &["Scan", "Filter", "Project", "Join", "UnionAll", "Aggregate", "Distinct", "Limit", "Rename"];
const EXPR_VARIANTS: &[&str] = &["Column", "Literal", "Unary", "Binary"];

const ALLOWED_REL_MATCHES: &[&str] = &[
    "crates/frontend/src/prepare/scope.rs",
    "crates/laws/src/shared/options/filtered.rs",
    "crates/solver/src/relational/mod.rs",
    "crates/solver/src/text_domain.rs",
];

const ALLOWED_EXPR_MATCHES: &[&str] = &[
    "crates/frontend/src/lower/analyze.rs",
    "crates/frontend/src/lower/cast.rs",
    "crates/frontend/src/lower/compare.rs",
    "crates/frontend/src/lower/integer.rs",
    "crates/laws/src/relation.rs",
    "crates/laws/src/shared/eval.rs",
    "crates/solver/src/scalar/mod.rs",
];

pub(crate) fn check(diff: &Diff, violations: &mut Vec<String>) -> io::Result<()> {
    let mut seen_rel = BTreeSet::new();
    let mut seen_expr = BTreeSet::new();
    for path in diff.files.iter().filter(|path| is_non_ir_source(path)) {
        let text =
            fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
        let file = syn::parse_file(&text)
            .map_err(|e| io::Error::other(format!("{path}: parse failed: {e}")))?;
        let imports = ImportedVariants::from_file(&file);
        let mut checker = WalkChecker {
            path,
            imports,
            violations,
            seen_rel: &mut seen_rel,
            seen_expr: &mut seen_expr,
        };
        checker.visit_file(&file);
    }
    report_stale_allowlist(
        diff,
        ALLOWED_REL_MATCHES,
        &seen_rel,
        "RelationalExpression",
        violations,
    );
    report_stale_allowlist(diff, ALLOWED_EXPR_MATCHES, &seen_expr, "ScalarExpression", violations);
    Ok(())
}

fn report_stale_allowlist(
    diff: &Diff,
    allowlist: &[&str],
    seen: &BTreeSet<String>,
    enum_name: &str,
    violations: &mut Vec<String>,
) {
    let full_workspace = diff.files.contains("crates/ir/src/lib.rs")
        && diff.files.contains("crates/solver/src/lib.rs");
    for &path in allowlist {
        if (full_workspace || diff.files.contains(path)) && !seen.contains(path) {
            violations.push(format!(
                "tools/check-policy/src/walks.rs: stale {enum_name} allowlist entry `{path}` no longer exhaustively matches {enum_name}"
            ));
        }
    }
}

fn is_non_ir_source(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("crates/") else {
        return false;
    };
    if rest.starts_with("ir/") {
        return false;
    }
    let Some((_, tail)) = rest.split_once('/') else {
        return false;
    };
    tail.starts_with("src/")
        && path.strip_suffix(".rs").is_some()
        && !path.ends_with("/tests.rs")
        && !path.contains("/tests/")
        && !path.contains("/test_support")
}

#[derive(Default)]
struct ImportedVariants {
    rel: BTreeSet<String>,
    expr: BTreeSet<String>,
    rel_aliases: BTreeSet<String>,
    expr_aliases: BTreeSet<String>,
}

impl ImportedVariants {
    fn from_file(file: &syn::File) -> Self {
        let mut collected = Self::default();
        collected.rel_aliases.insert("RelationalExpression".to_owned());
        collected.expr_aliases.insert("ScalarExpression".to_owned());
        collected.visit_file(file);
        collected
    }
}

impl<'ast> Visit<'ast> for ImportedVariants {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        if !has_cfg_test(&item.attrs) {
            collect_use_tree(&item.tree, None, self);
        }
    }
}

fn collect_use_tree(tree: &UseTree, parent: Option<&str>, out: &mut ImportedVariants) {
    match tree {
        UseTree::Path(path) => {
            let ident = path.ident.to_string();
            let next = if ident == "RelationalExpression" || ident == "ScalarExpression" {
                Some(ident.as_str())
            } else {
                parent
            };
            collect_use_tree(&path.tree, next, out);
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_use_tree(item, parent, out);
            }
        }
        UseTree::Name(name) => record_import(parent, &name.ident.to_string(), out),
        UseTree::Rename(rename) => record_rename(parent, rename, out),
        UseTree::Glob(_) => record_glob(parent, out),
    }
}

fn record_rename(parent: Option<&str>, rename: &syn::UseRename, out: &mut ImportedVariants) {
    let source = rename.ident.to_string();
    let alias = rename.rename.to_string();
    if parent.is_none() && source == "RelationalExpression" {
        out.rel_aliases.insert(alias);
    } else if parent.is_none() && source == "ScalarExpression" {
        out.expr_aliases.insert(alias);
    } else {
        record_import(parent, &alias, out);
    }
}

fn record_glob(parent: Option<&str>, out: &mut ImportedVariants) {
    if parent == Some("RelationalExpression") {
        out.rel.extend(REL_VARIANTS.iter().map(|v| (*v).to_owned()));
    } else if parent == Some("ScalarExpression") {
        out.expr.extend(EXPR_VARIANTS.iter().map(|v| (*v).to_owned()));
    }
}

fn record_import(parent: Option<&str>, name: &str, out: &mut ImportedVariants) {
    if parent == Some("RelationalExpression") && REL_VARIANTS.contains(&name) {
        out.rel.insert(name.to_owned());
    } else if parent == Some("ScalarExpression") && EXPR_VARIANTS.contains(&name) {
        out.expr.insert(name.to_owned());
    }
}

struct WalkChecker<'a> {
    path: &'a str,
    imports: ImportedVariants,
    violations: &'a mut Vec<String>,
    seen_rel: &'a mut BTreeSet<String>,
    seen_expr: &'a mut BTreeSet<String>,
}

impl<'ast> Visit<'ast> for WalkChecker<'_> {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if has_cfg_test(&item.attrs) {
            return;
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_expr_match(&mut self, expr: &'ast ExprMatch) {
        let mut rel = BTreeSet::new();
        let mut expr_vars = BTreeSet::new();
        for arm in &expr.arms {
            collect_pat_variants(&arm.pat, &self.imports, &mut rel, &mut expr_vars);
        }
        let span: Span = expr.match_token.span();
        if rel.len() == REL_VARIANTS.len() {
            self.seen_rel.insert(self.path.to_owned());
            if !ALLOWED_REL_MATCHES.contains(&self.path) {
                self.violations.push(format!(
                    "{}:{}: exhaustive match over RelationalExpression outside allowlisted SQL-decision modules; use RelationalExpression::{{inputs, expressions, map_inputs, nodes, scanned_tables, max_rows}}",
                    self.path,
                    span.start().line
                ));
            }
        }
        if expr_vars.len() == EXPR_VARIANTS.len() {
            self.seen_expr.insert(self.path.to_owned());
            if !ALLOWED_EXPR_MATCHES.contains(&self.path) {
                self.violations.push(format!(
                    "{}:{}: exhaustive match over ScalarExpression outside allowlisted SQL-decision modules; use ScalarExpression::{{children, nodes, columns, conjuncts, try_map_columns}}",
                    self.path,
                    span.start().line
                ));
            }
        }
        visit::visit_expr_match(self, expr);
    }
}

fn collect_pat_variants(
    pat: &Pat,
    imports: &ImportedVariants,
    rel: &mut BTreeSet<String>,
    expr: &mut BTreeSet<String>,
) {
    match pat {
        Pat::Or(pat_or) => {
            for case in &pat_or.cases {
                collect_pat_variants(case, imports, rel, expr);
            }
        }
        Pat::Reference(r) => collect_pat_variants(&r.pat, imports, rel, expr),
        Pat::Paren(p) => collect_pat_variants(&p.pat, imports, rel, expr),
        Pat::Struct(s) => record_path(&s.path, imports, rel, expr),
        Pat::TupleStruct(ts) => record_path(&ts.path, imports, rel, expr),
        Pat::Path(p) => record_path(&p.path, imports, rel, expr),
        Pat::Ident(id) => {
            if let Some((_, subpat)) = &id.subpat {
                collect_pat_variants(subpat, imports, rel, expr);
            } else {
                record_bare(&id.ident.to_string(), imports, rel, expr);
            }
        }
        Pat::Const(_)
        | Pat::Lit(_)
        | Pat::Macro(_)
        | Pat::Range(_)
        | Pat::Rest(_)
        | Pat::Slice(_)
        | Pat::Tuple(_)
        | Pat::Type(_)
        | Pat::Verbatim(_)
        | Pat::Wild(_)
        | _ => {}
    }
}

fn record_path(
    path: &syn::Path,
    imports: &ImportedVariants,
    rel: &mut BTreeSet<String>,
    expr: &mut BTreeSet<String>,
) {
    let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    match segs.as_slice() {
        [single] => record_bare(single, imports, rel, expr),
        [.., prefix, variant] if imports.rel_aliases.contains(prefix) => {
            if REL_VARIANTS.contains(&variant.as_str()) {
                rel.insert(variant.clone());
            }
        }
        [.., prefix, variant] if imports.expr_aliases.contains(prefix) => {
            if EXPR_VARIANTS.contains(&variant.as_str()) {
                expr.insert(variant.clone());
            }
        }
        _ => {}
    }
}

fn record_bare(
    name: &str,
    imports: &ImportedVariants,
    rel: &mut BTreeSet<String>,
    expr: &mut BTreeSet<String>,
) {
    if imports.rel.contains(name) {
        rel.insert(name.to_owned());
    }
    if imports.expr.contains(name) {
        expr.insert(name.to_owned());
    }
}
