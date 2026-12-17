use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

pub(crate) fn check(violations: &mut Vec<String>) -> io::Result<()> {
    let dir = Path::new("docs/adr");
    if !dir.exists() {
        return Ok(());
    }
    let mut by_number: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.strip_suffix(".md").is_none() || name_str.starts_with("draft-") {
            continue;
        }
        match parse_adr_number(name_str) {
            Some(number) => by_number.entry(number).or_default().push(name_str.to_owned()),
            None => violations.push(format!(
                "docs/adr/{name_str}: ADR filenames must start with `NNNN-` (4 digits) or `draft-`"
            )),
        }
    }
    check_numbering(&by_number, violations);
    Ok(())
}

fn parse_adr_number(name: &str) -> Option<u32> {
    let (prefix, rest) = name.split_once('-')?;
    if prefix.len() != 4 || rest.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    prefix.parse::<u32>().ok()
}

fn check_numbering(by_number: &BTreeMap<u32, Vec<String>>, violations: &mut Vec<String>) {
    for (number, files) in by_number {
        if files.len() > 1 {
            violations
                .push(format!("docs/adr: duplicate ADR number {number:04}: {}", files.join(", ")));
        }
    }
    let mut expected = 1u32;
    for &number in by_number.keys() {
        if number == 0 {
            continue;
        }
        if number != expected {
            violations.push(format!(
                "docs/adr: expected sequential ADR number {expected:04}, found {number:04}"
            ));
            expected = number;
        }
        expected += 1;
    }
}
