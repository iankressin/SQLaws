use std::collections::BTreeSet;
use std::{fs, io};

use proc_macro2::{TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{File, Ident, Item, LitStr, Token};

use crate::errors::has_cfg_test;
use crate::git::Diff;

const ROOT: &str = "crates/frontend/src/dialects/";
const REGISTRY: &str = "crates/frontend/src/dialects/mod.rs";

struct Registry {
    names: Vec<String>,
    rest: File,
}

impl Registry {
    fn read(text: &str) -> io::Result<Self> {
        let mut rest = parse(REGISTRY, text)?;
        let mut names = None;
        for item in &mut rest.items {
            let Item::Macro(call) = item else { continue };
            if !call.mac.path.is_ident("register_dialects") {
                continue;
            }
            if names.is_some() || !call.attrs.is_empty() || call.ident.is_some() {
                return Err(invalid("expected one unconditional register_dialects! invocation"));
            }
            let ids = call
                .mac
                .parse_body_with(Punctuated::<Ident, Token![,]>::parse_terminated)
                .map_err(|error| invalid(&error.to_string()))?;
            let ids: Vec<_> = ids.iter().map(ToString::to_string).collect();
            if ids.is_empty() || ids.iter().any(|id| !valid_name(id)) {
                return Err(invalid("expected lowercase dialect module names"));
            }
            if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
                return Err(invalid("duplicate dialect registration"));
            }
            names = Some(ids);
            call.mac.tokens = TokenStream::new();
        }
        let names = names.ok_or_else(|| invalid("missing register_dialects! invocation"))?;
        Ok(Self { names, rest })
    }

    fn check_files(&self, files: &BTreeSet<String>, violations: &mut Vec<String>) {
        let mut expected: BTreeSet<_> = self.names.iter().map(|name| module(name)).collect();
        expected.insert(module("shared"));
        for path in expected.difference(files) {
            violations.push(format!("{path}: missing registered dialect module"));
        }
        for path in files.difference(&expected) {
            if path.starts_with(ROOT) && path != REGISTRY {
                violations.push(format!("{path}: expected one registered file per dialect"));
            }
        }
    }

    fn check_addition(&self, old: &Self, changed: &BTreeSet<String>, violations: &mut Vec<String>) {
        let Some(extra) = self.names.strip_prefix(old.names.as_slice()) else {
            violations.push(format!("{REGISTRY}: keep existing dialect registrations in order"));
            return;
        };
        if extra.is_empty() {
            return;
        }
        let [name] = extra else {
            violations
                .push(format!("{REGISTRY}: add one dialect per PR. Check against its parent."));
            return;
        };
        if self.rest != old.rest {
            violations.push(format!("{REGISTRY}: only append the new dialect name"));
        }
        let new_file = module(name);
        for path in changed {
            if path != REGISTRY && path != &new_file && !supporting_file(path) {
                violations.push(format!(
                    "{path}: adding {name} may change only {new_file} and its registration in production. Move shared changes to a prerequisite PR."
                ));
            }
        }
    }
}

fn module(name: &str) -> String {
    format!("{ROOT}{name}.rs")
}

fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && !matches!(name, "mod" | "shared")
}

fn invalid(message: &str) -> io::Error {
    io::Error::other(format!("{REGISTRY}: {message}"))
}

fn parse(path: &str, text: &str) -> io::Result<File> {
    syn::parse_file(text).map_err(|error| io::Error::other(format!("{path}: {error}")))
}

fn package_file(path: &str) -> Option<(&str, &str)> {
    let (group, rest) = path.split_once('/')?;
    let (_, file) = rest.split_once('/')?;
    Some((group, file))
}

fn supporting_file(path: &str) -> bool {
    if path == "README.md" || path.starts_with("docs/") {
        return true;
    }
    match package_file(path) {
        Some(("crates", file)) => {
            file.starts_with("tests/") || file == "src/tests.rs" || file.starts_with("src/tests/")
        }
        Some(("packages", file)) => file.starts_with("test/"),
        _ => false,
    }
}

fn consumer(path: &str) -> bool {
    let Some((group, file)) = package_file(path) else { return false };
    if !file.starts_with("src/") {
        return false;
    }
    match group {
        "crates" => {
            file.strip_suffix(".rs").is_some()
                && !file.ends_with("/tests.rs")
                && !file.contains("/tests/")
        }
        "packages" => file.strip_suffix(".ts").is_some() || file.strip_suffix(".js").is_some(),
        _ => false,
    }
}

struct References<'a> {
    names: &'a [String],
    hits: Vec<(usize, String)>,
}

impl References<'_> {
    fn record(&mut self, line: usize, token: &str) {
        let word = token.to_ascii_lowercase();
        for id in self.names {
            let suffix = word.strip_prefix(id);
            if word == *id
                || suffix.is_some_and(|tail| tail.ends_with("dialect") || tail.starts_with('_'))
                || word.strip_suffix(id).is_some_and(|head| head.ends_with('_'))
            {
                self.hits.push((line, id.clone()));
            }
        }
    }

    fn literal(&mut self, token: TokenTree) {
        if let Ok(text) = syn::parse2::<LitStr>(token.into()) {
            self.visit_lit_str(&text);
        }
    }

    fn tokens(&mut self, stream: TokenStream) {
        for token in stream {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(id) => self.visit_ident(&id),
                TokenTree::Literal(_) => self.literal(token),
                TokenTree::Punct(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for References<'_> {
    fn visit_ident(&mut self, id: &'ast Ident) {
        self.record(id.span().start().line, &id.to_string());
    }

    fn visit_lit_str(&mut self, text: &'ast LitStr) {
        self.record(text.span().start().line, &text.value());
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.visit_path(&mac.path);
        self.tokens(mac.tokens.clone());
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !has_cfg_test(&item.attrs) {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !has_cfg_test(&item.attrs) {
            visit::visit_item_fn(self, item);
        }
    }
}

fn references<'a>(
    path: &str,
    source: &'a str,
    names: &[String],
) -> io::Result<Vec<(usize, String, &'a str)>> {
    let mut refs = References { names, hits: Vec::new() };
    if path == REGISTRY && !source.is_empty() {
        refs.visit_file(&Registry::read(source)?.rest);
    } else if path.strip_suffix(".rs").is_some() {
        refs.visit_file(&parse(path, source)?);
    } else {
        for (line, text) in source.lines().enumerate() {
            for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                refs.record(line + 1, word);
            }
        }
    }
    let lines: Vec<_> = source.lines().collect();
    Ok(refs
        .hits
        .into_iter()
        .filter_map(|(line, name)| {
            let text = lines.get(line.checked_sub(1)?)?;
            (path != module(&name)).then_some((line, name, text.trim()))
        })
        .collect())
}

fn check_consumer(
    path: &str,
    old: &str,
    new: &str,
    names: &[String],
    violations: &mut Vec<String>,
) -> io::Result<()> {
    let mut inherited = references(path, old, names)?;
    for (line, name, text) in references(path, new, names)? {
        if let Some(index) = inherited.iter().position(|(_, id, code)| id == &name && *code == text)
        {
            inherited.swap_remove(index);
        } else {
            violations.push(format!("{path}:{line}: reference to dialect {name}. Use a shared capability or registry metadata."));
        }
    }
    Ok(())
}

pub(crate) fn check(diff: &Diff, violations: &mut Vec<String>) -> io::Result<()> {
    if !diff.files.contains(REGISTRY) {
        if diff.original.contains(REGISTRY)
            || diff.files.contains("crates/frontend/src/lib.rs")
            || diff.files.iter().any(|path| path.starts_with(ROOT))
        {
            violations.push(format!("{REGISTRY}: missing dialect registry"));
        }
        return Ok(());
    }
    let registry = Registry::read(&fs::read_to_string(REGISTRY)?)?;
    registry.check_files(&diff.files, violations);
    if diff.original.contains(REGISTRY) {
        let old = Registry::read(&diff.before(REGISTRY)?)?;
        registry.check_addition(&old, &diff.changed, violations);
    } else if registry.names.len() != 1 {
        violations.push(format!("{REGISTRY}: start the registry with just the default dialect"));
    }
    for path in diff.changed.intersection(&diff.files).filter(|path| consumer(path)) {
        check_consumer(
            path,
            &diff.before(path)?,
            &fs::read_to_string(path)?,
            &registry.names,
            violations,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_unconditional_list_of_unique_modules_is_required() {
        for source in [
            "",
            "register_dialects!();",
            "register_dialects!(one, one);",
            "register_dialects!(one); register_dialects!(two);",
            "register_dialects!(one::Two);",
            "register_dialects!(shared);",
            "register_dialects!(One);",
            "#[cfg(test)] register_dialects!(one);",
        ] {
            assert!(Registry::read(source).is_err(), "{source}");
        }
    }

    #[test]
    fn missing_extra_and_nested_modules_are_reported() {
        let registry = Registry::read("register_dialects!(one, two);").unwrap();
        let mut files = BTreeSet::from([REGISTRY.to_owned(), module("shared"), module("one")]);
        let mut errors = Vec::new();
        registry.check_files(&files, &mut errors);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("two.rs"));
        files.insert(module("two"));
        errors.clear();
        registry.check_files(&files, &mut errors);
        assert!(errors.is_empty());
        files.extend([module("orphan"), module("two/helper")]);
        registry.check_files(&files, &mut errors);
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn a_dialect_adds_one_file_and_one_name_against_its_parent() {
        let old = Registry::read("register_dialects!(one);").unwrap();
        let mut files = BTreeSet::from([
            REGISTRY.to_owned(),
            module("two"),
            "README.md".to_owned(),
            "docs/example.md".to_owned(),
            "crates/cli/tests/fixtures/sql/example.sql".to_owned(),
            "crates/lsp/src/tests.rs".to_owned(),
            "packages/node/test/verify.test.ts".to_owned(),
        ]);
        let mut errors = Vec::new();
        let valid = Registry::read("register_dialects!(one, two,);").unwrap();
        valid.check_addition(&old, &files, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        for source in [
            "register_dialects!(two, one);",
            "register_dialects!(one, two, three);",
            "register_dialects!(one, two); fn side_effect() {}",
        ] {
            let mut errors = Vec::new();
            Registry::read(source).unwrap().check_addition(&old, &files, &mut errors);
            assert_eq!(errors.len(), 1, "{source}");
        }
        files.extend([
            module("one"),
            module("shared"),
            "crates/cli/src/main.rs".to_owned(),
            "packages/node/src/source.ts".to_owned(),
        ]);
        valid.check_addition(&old, &files, &mut errors);
        assert_eq!(errors.len(), 4, "{errors:?}");
    }

    #[test]
    fn consumers_must_not_dispatch_on_dialect_names() {
        let names = ["one".to_owned(), "two".to_owned()];
        let mut errors = Vec::new();
        let rust = "crates/example/src/lib.rs";
        let ts = "packages/example/src/source.ts";
        for (path, source) in [
            (rust, r#"fn f() { if id == "two" {} }"#),
            (rust, r#"fn f() { matches!(id, "two"); }"#),
            (rust, "fn f() { let _ = TwoDialect {}; }"),
            (rust, "fn is_two() -> bool { true }"),
            (rust, "fn two_tokens() {}"),
            (ts, "if (id === 'two') return false"),
            (&module("one"), "use super::two as other;"),
            (&module("shared"), "fn f() { two::special(); }"),
        ] {
            errors.clear();
            check_consumer(path, "", source, &names, &mut errors).unwrap();
            assert_eq!(errors.len(), 1, "{source}");
        }
    }

    #[test]
    fn registered_modules_and_tests_can_name_their_dialect_but_copies_fail() {
        let names = ["one".to_owned()];
        let mut errors = Vec::new();
        let path = "crates/example/src/lib.rs";
        let call = "fn f() { one::run(); }\n";
        check_consumer(&module("one"), "", call, &names, &mut errors).unwrap();
        check_consumer(REGISTRY, "", "register_dialects!(one);", &names, &mut errors).unwrap();
        let tests = format!("{call}#[cfg(test)] mod tests {{ {call} }}");
        check_consumer(path, call, &tests, &names, &mut errors).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        check_consumer(path, call, &call.repeat(2), &names, &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
    }
}
