use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sqlws_ir::SqlType::{Int, Numeric, Text};
use sqlws_ir::{LawName, SqlType, TableName, TableSchema};
use sqlws_laws::{Relation, Site, bind, candidates, forms, names, readme_table};

use super::duck::duckdb_judges;
use super::examples::{call_in, forms_of};
use crate::support::dsl::{catalog, null_col, table_schema};
use crate::support::host::CatalogHost;

const LAW_FILES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../laws/src/laws");
const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md");
const README_BEGIN: &str = "<!-- laws:begin -->\n";
const README_END: &str = "<!-- laws:end -->";
const PLAN_BUILDERS: [&str; 5] =
    ["BinaryOp", "UnaryOp", "AggOp", "JoinKind", "RelationalExpression"];
const MODULE_PATHS: [&str; 2] = ["super::", "laws::"];

#[test]
fn every_law_offers_candidates_that_bind() {
    let catalog = catalog(vec![
        nullable_table("parent", &[("id", Int), ("amount", Numeric), ("label", Text)]),
        nullable_table(
            "child",
            &[("id", Int), ("parent_id", Int), ("amount", Int), ("rate", Numeric)],
        ),
    ]);
    let child = TableName::public("child");
    let host = CatalogHost { catalog: &catalog };
    let subject = Relation::from_table(&catalog, &child).expect("child is in the catalog");
    for law in names() {
        let entry_forms = forms(&law).unwrap_or_else(|err| panic!("`{law}` has forms: {err:?}"));
        for form in forms_of(entry_forms) {
            let site = Site { subject: &subject, host: &host, form };
            assert_candidates_bind(&law, &site, &child);
        }
    }
}

fn nullable_table(name: &str, columns: &[(&str, SqlType)]) -> (TableName, TableSchema) {
    table_schema(name, columns.iter().map(|(column, ty)| null_col(column, *ty)).collect())
}

fn assert_candidates_bind(law: &LawName, site: &Site<'_>, subject: &TableName) {
    let form = site.form;
    let offered =
        candidates(law, site).unwrap_or_else(|err| panic!("`{law}` offers candidates: {err:?}"));
    assert!(!offered.is_empty(), "`{law}` offers no candidate in {form} form");
    for call in offered {
        let call = call_in(form, &call, subject);
        if let Err(err) = bind(&call, site) {
            panic!("`{law}` offers {call:?} in {form} form, which does not bind: {err:?}");
        }
    }
}

#[test]
fn duckdb_judges_every_law_but_finite() {
    let unjudged: Vec<LawName> = names().into_iter().filter(|law| !duckdb_judges(law)).collect();
    assert_eq!(unjudged, [LawName::new("finite")]);
}

#[test]
fn every_law_file_is_in_the_registry() {
    let files: BTreeSet<String> = law_files().iter().map(|path| stem(path)).collect();
    let registry: BTreeSet<String> = names().iter().map(|law| law.as_str().to_owned()).collect();
    assert_eq!(files, registry, "the law files and the registry must list the same laws");
}

#[test]
fn readme_law_table_equals_the_registry_table() {
    let readme = fs::read_to_string(README).expect("README.md must be readable");
    let (_, from_begin) =
        readme.split_once(README_BEGIN).expect("README.md must mark the law table's start");
    let (table, _) =
        from_begin.split_once(README_END).expect("README.md must mark the law table's end");
    assert_eq!(table, readme_table(), "README.md's law table must be `readme_table()`");
}

#[test]
fn law_files_use_shared_and_not_each_other() {
    let files = law_files();
    let laws: BTreeSet<String> = files.iter().map(|path| stem(path)).collect();
    for path in &files {
        let source = fs::read_to_string(path).expect("a law file must be readable");
        let own = stem(path);
        for word in PLAN_BUILDERS {
            assert!(!source.contains(word), "{} names `{word}`", path.display());
        }
        for other in laws.iter().filter(|law| **law != own) {
            assert!(
                !reaches_module(&source, other),
                "{} reaches the law `{other}`",
                path.display()
            );
        }
    }
}

fn law_files() -> Vec<PathBuf> {
    let entries = fs::read_dir(LAW_FILES).expect("the law directory must be readable");
    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.expect("a law directory entry must be readable").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .filter(|path| stem(path) != "mod")
        .collect();
    files.sort();
    files
}

fn stem(path: &Path) -> String {
    let stem = path.file_stem().and_then(|stem| stem.to_str());
    stem.unwrap_or_else(|| panic!("{} must have a UTF-8 stem", path.display())).to_owned()
}

fn reaches_module(source: &str, law: &str) -> bool {
    MODULE_PATHS.iter().any(|prefix| {
        let path = format!("{prefix}{law}");
        source.match_indices(&path).any(|(at, _)| !continues_identifier(&source[at + path.len()..]))
    })
}

fn continues_identifier(rest: &str) -> bool {
    rest.chars().next().is_some_and(|next| next.is_alphanumeric() || next == '_')
}
