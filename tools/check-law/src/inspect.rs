use std::collections::BTreeSet;
use std::{fs, io};

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Expr, File, ImplItemConst, Lit, LitStr, Pat, UseTree};

use crate::git::Diff;
use crate::source::{Sources, law_module, parse};

/// The file that runs the CLI, and the subcommand that a law can share its name with.
const CLI_RUNNER: &str = "crates/lsp/src/worker.rs";
const SUBCOMMAND: &str = "check";

#[derive(Default)]
struct Names {
    modules: BTreeSet<String>,
    laws: BTreeSet<String>,
    fields: BTreeSet<String>,
    evidence: BTreeSet<String>,
}

impl Names {
    fn register(&mut self, module: &str, file: &File) {
        self.modules.insert(module.to_owned());
        self.laws.insert(module.to_owned());
        self.visit_file(file);
    }

    fn law_reference(&self, value: &str) -> Option<&String> {
        if let Some(name) = self.laws.get(value) {
            return Some(name);
        }
        let prefixes = ["`", "@law ", "@axiom "];
        if !prefixes.iter().any(|prefix| value.contains(prefix)) {
            return None;
        }
        self.laws
            .iter()
            .find(|name| prefixes.iter().any(|prefix| value.contains(&format!("{prefix}{name}("))))
    }
}

struct Strings<F>(F);

impl<F: FnMut(&LitStr)> Visit<'_> for Strings<F> {
    fn visit_lit_str(&mut self, value: &LitStr) {
        (self.0)(value);
    }
}

impl Visit<'_> for Names {
    fn visit_impl_item_const(&mut self, item: &ImplItemConst) {
        if item.ident == "PARAMS" {
            Strings(|value: &LitStr| {
                self.fields.insert(value.value());
            })
            .visit_expr(&item.expr);
            return;
        }
        let Expr::Struct(value) = &item.expr else { return };
        for field in &value.fields {
            let syn::Member::Named(key) = &field.member else { continue };
            let Some(text) = literal(&field.expr) else { continue };
            if item.ident == "DOC" && key == "name" {
                self.laws.insert(text.value());
            }
            if item.ident == "EVIDENCE" && key == "key" {
                self.evidence.insert(text.value());
            }
        }
    }
}

fn inner(expr: &Expr) -> &Expr {
    if let Expr::Paren(group) = expr {
        return inner(&group.expr);
    }
    if let Expr::Reference(reference) = expr {
        return inner(&reference.expr);
    }
    expr
}

fn literal(expr: &Expr) -> Option<&LitStr> {
    let Expr::Lit(value) = inner(expr) else { return None };
    let Lit::Str(text) = &value.lit else { return None };
    Some(text)
}

fn parameter(ident: &syn::Ident) -> bool {
    matches!(
        ident.to_string().as_str(),
        "Param" | "param" | "params" | "field" | "field_name" | "fields" | "key" | "parameter"
    )
}

fn refers_to(expr: &Expr, check: fn(&syn::Ident) -> bool) -> bool {
    let expr = inner(expr);
    if let Expr::Path(path) = expr {
        return path.path.segments.iter().any(|s| check(&s.ident));
    }
    if let Expr::Field(field) = expr
        && let syn::Member::Named(name) = &field.member
    {
        return check(name) || refers_to(&field.base, check);
    }
    if let Expr::MethodCall(method) = expr {
        return check(&method.method) || refers_to(&method.receiver, check);
    }
    if let Expr::Call(call) = expr {
        return refers_to(&call.func, check);
    }
    false
}

/// The arguments after the subcommand in `command.args(["check", ...])`.
fn after_subcommand(call: &syn::ExprMethodCall) -> Option<impl Iterator<Item = &Expr>> {
    let Expr::Path(receiver) = call.receiver.as_ref() else { return None };
    let Some(Expr::Array(arguments)) = call.args.first() else { return None };
    let runs_command = receiver.path.is_ident("command") && call.method == "args";
    let mut arguments = arguments.elems.iter();
    let subcommand = arguments.next().and_then(literal)?;
    (runs_command && subcommand.value() == SUBCOMMAND).then_some(arguments)
}

struct Inspector<'a> {
    names: &'a Names,
    local: Names,
    module: Option<&'a str>,
    runs_cli: bool,
    issues: BTreeSet<(usize, String)>,
}

impl Inspector<'_> {
    fn report(&mut self, span: Span, reason: String) {
        self.issues.insert((span.start().line, reason));
    }

    fn field(&mut self, text: &LitStr) {
        self.report(
            text.span(),
            format!(
                "hardcoded parameter {:?}. Read the field from registry metadata.",
                text.value()
            ),
        );
    }

    fn known_field(&mut self, text: &LitStr) {
        if self.module.is_none() && self.names.fields.contains(&text.value()) {
            self.field(text);
        }
    }

    fn pattern_fields(&mut self, pattern: &Pat) {
        Strings(|value: &LitStr| self.known_field(value)).visit_pat(pattern);
    }

    fn sibling(&mut self, ident: &syn::Ident) {
        let name = ident.to_string();
        if self.module != Some(&name) && self.names.modules.contains(&name) {
            self.report(
                ident.span(),
                format!("dependency on law {name:?}. Extract a shared helper instead."),
            );
        }
    }

    fn imports(&mut self, tree: &UseTree, parent: bool) {
        match tree {
            UseTree::Path(path) => {
                if parent {
                    self.sibling(&path.ident);
                }
                self.imports(&path.tree, path.ident == "super" || path.ident == "laws");
            }
            UseTree::Group(group) => {
                for child in &group.items {
                    self.imports(child, parent);
                }
            }
            UseTree::Name(name) if parent => self.sibling(&name.ident),
            UseTree::Rename(rename)
                if rename.ident == "super"
                    || rename.ident == "laws"
                    || parent && rename.ident == "self" =>
            {
                self.report(
                    rename.ident.span(),
                    "alias for the sibling law namespace. Import shared helpers explicitly."
                        .to_owned(),
                );
            }
            UseTree::Rename(rename) if parent => self.sibling(&rename.ident),
            UseTree::Glob(glob) if parent => self.report(
                glob.star_token.span,
                "wildcard import of sibling laws. Import shared helpers explicitly.".to_owned(),
            ),
            UseTree::Name(_) | UseTree::Rename(_) | UseTree::Glob(_) => {}
        }
    }

    fn macro_literals(&mut self, tokens: TokenStream, pattern: bool) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.macro_literals(group.stream(), pattern),
                TokenTree::Literal(_) => self.macro_literal(token, pattern),
                TokenTree::Ident(_) | TokenTree::Punct(_) => {}
            }
        }
    }

    fn macro_literal(&mut self, token: TokenTree, pattern: bool) {
        let Ok(text) = syn::parse2::<LitStr>(token.into()) else { return };
        self.visit_lit_str(&text);
        if pattern {
            self.known_field(&text);
        }
    }
}

impl<'ast> Visit<'ast> for Inspector<'_> {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if !attr.path().is_ident("doc") {
            visit::visit_attribute(self, attr);
        }
    }

    fn visit_lit_str(&mut self, text: &'ast LitStr) {
        let s = text.value();
        if self.module == Some(s.as_str())
            || self.local.laws.contains(&s)
            || self.local.evidence.contains(&s)
        {
            return;
        }
        if let Some(name) = self.names.law_reference(&s)
            && (self.module.is_none() || name == &s)
        {
            self.report(
                text.span(),
                format!("hardcoded law {name:?}. Use registry metadata to select the behavior."),
            );
        } else if self.names.evidence.contains(&s) {
            self.report(
                text.span(),
                format!("hardcoded evidence key {s:?}. Use the registered evidence descriptor."),
            );
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let matches_param = mac.path.is_ident("matches")
            && mac
                .tokens
                .clone()
                .into_iter()
                .any(|t| matches!(t, TokenTree::Ident(name) if parameter(&name)));
        if let Ok(args) = mac
            .parse_body_with(syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated)
        {
            for arg in args {
                self.visit_expr(&arg);
            }
            if !matches_param {
                return;
            }
        }
        self.macro_literals(mac.tokens.clone(), matches_param);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if self.module.is_some() {
            self.imports(&item.tree, false);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let mut parent = false;
        for segment in &path.segments {
            if parent && self.module.is_some() {
                self.sibling(&segment.ident);
            }
            parent = segment.ident == "super" || segment.ident == "laws";
        }
        visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if self.runs_cli
            && let Some(arguments) = after_subcommand(call)
        {
            for argument in arguments {
                self.visit_expr(argument);
            }
            return;
        }
        if self.module.is_none()
            && (call.method == "get" || call.method == "with")
            && let Some(field) = call.args.first().and_then(literal)
            && !self.local.fields.contains(&field.value())
            && (refers_to(&call.receiver, |ident| {
                ident == "Call" || ident == "call" || ident == "axiom" || ident == "args"
            }) || refers_to(&call.receiver, parameter)
                && self.names.fields.contains(&field.value()))
        {
            self.field(field);
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_binary(&mut self, expr: &'ast syn::ExprBinary) {
        if matches!(expr.op, syn::BinOp::Eq(_) | syn::BinOp::Ne(_))
            && (refers_to(&expr.left, parameter) || refers_to(&expr.right, parameter))
        {
            for text in [literal(&expr.left), literal(&expr.right)].into_iter().flatten() {
                self.known_field(text);
            }
        }
        visit::visit_expr_binary(self, expr);
    }

    fn visit_expr_let(&mut self, expr: &'ast syn::ExprLet) {
        if refers_to(&expr.expr, parameter) {
            self.pattern_fields(&expr.pat);
        }
        visit::visit_expr_let(self, expr);
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        if refers_to(&expr.expr, parameter) {
            for arm in &expr.arms {
                self.pattern_fields(&arm.pat);
            }
        }
        visit::visit_expr_match(self, expr);
    }

    fn visit_pat(&mut self, pat: &'ast Pat) {
        let is_param = |path: &syn::Path| path.segments.iter().any(|s| s.ident == "Param");
        if matches!(pat, Pat::TupleStruct(item) if is_param(&item.path))
            || matches!(pat, Pat::Struct(item) if is_param(&item.path))
        {
            self.pattern_fields(pat);
        }
        visit::visit_pat(self, pat);
    }
}

fn findings(names: &Names, path: &str, file: &File) -> BTreeSet<(usize, String)> {
    let mut local = Names::default();
    if path.starts_with("crates/laws/src/") {
        local.visit_file(file);
    }
    let mut inspector = Inspector {
        names,
        local,
        module: law_module(path),
        runs_cli: path == CLI_RUNNER,
        issues: BTreeSet::new(),
    };
    inspector.visit_file(file);
    inspector.issues
}

fn original_names(sources: &Sources, diff: &Diff) -> io::Result<Names> {
    let mut names = Names::default();
    for (path, file) in &sources.files {
        let Some(name) = law_module(path) else { continue };
        if !diff.changed.contains(path) {
            names.register(name, file);
        } else if !diff.added().any(|added| added == path) {
            names.register(name, &parse(path, &diff.before(path)?)?);
        }
    }
    Ok(names)
}

fn remove_unchanged_cases(
    path: &str,
    diff: &Diff,
    previous: &Names,
    issues: &mut BTreeSet<(usize, String)>,
) -> io::Result<()> {
    let original = diff.before(path)?;
    let current = fs::read_to_string(path)?;
    let old = parse(path, &original)?;
    let mut inherited: Vec<_> = findings(previous, path, &old)
        .into_iter()
        .map(|(line, reason)| (original.lines().nth(line - 1), reason))
        .collect();
    issues.retain(|(line, reason)| {
        let text = current.lines().nth(line - 1);
        let Some(index) = inherited.iter().position(|(old, why)| *old == text && why == reason)
        else {
            return true;
        };
        inherited.swap_remove(index);
        false
    });
    Ok(())
}

pub(crate) fn check(sources: &Sources, diff: &Diff) -> io::Result<Vec<String>> {
    let mut names = Names::default();
    for (path, file) in &sources.files {
        if let Some(name) = law_module(path) {
            names.register(name, file);
        }
    }
    let previous = original_names(sources, diff)?;
    let mut violations = Vec::new();
    for (path, file) in &sources.files {
        let mut issues = findings(&names, path, file);
        if matches!(
            path.as_str(),
            "crates/frontend/src/directives/help.rs"
                | "crates/solver/tests/integration/fuzz/sample.rs"
        ) && !issues.is_empty()
        {
            remove_unchanged_cases(path, diff, &previous, &mut issues)?;
        }
        for (line, reason) in issues {
            violations.push(format!("{path}:{line}: {reason}"));
        }
    }
    Ok(violations)
}
