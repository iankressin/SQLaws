use std::str::FromStr;

/// Splits a tab-separated table into rows of `N` fields after checking its header line.
pub(crate) fn rows<'a, const N: usize>(table: &'a str, header: [&str; N]) -> Vec<[&'a str; N]> {
    let mut lines = table.lines();
    let found: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
    assert_eq!(found, header, "table header");
    lines
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            fields.try_into().unwrap_or_else(|_| panic!("expected {N} fields in {line:?}"))
        })
        .collect()
}

/// Fails listing every case for which `mismatch_of` describes a mismatch.
pub(crate) fn assert_no_mismatches<C>(cases: &[C], mismatch_of: impl Fn(&C) -> Option<String>) {
    let mismatches: Vec<String> = cases.iter().filter_map(mismatch_of).collect();
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

/// Decodes the Rust string escapes `\t`, `\n`, `\r`, `\\` and `\u{hex}` that table fields use
/// for characters a tab-separated line cannot hold or would hide.
pub(crate) fn unescape(field: &str) -> String {
    let mut text = String::with_capacity(field.len());
    let mut rest = field;
    while let Some((plain, escaped)) = rest.split_once('\\') {
        let (decoded, after) =
            decode_escape(escaped).unwrap_or_else(|| panic!("bad escape in {field:?}"));
        text.push_str(plain);
        text.push(decoded);
        rest = after;
    }
    text.push_str(rest);
    text
}

fn decode_escape(escaped: &str) -> Option<(char, &str)> {
    let mut chars = escaped.chars();
    let decoded = match chars.next()? {
        't' => '\t',
        'n' => '\n',
        'r' => '\r',
        '\\' => '\\',
        'u' => {
            let (hex, after) = chars.as_str().strip_prefix('{')?.split_once('}')?;
            return Some((char::from_u32(u32::from_str_radix(hex, 16).ok()?)?, after));
        }
        _ => return None,
    };
    Some((decoded, chars.as_str()))
}

/// Parses a number whose digits may be grouped with `_`, as in Rust literals.
pub(crate) fn number<T: FromStr>(field: &str) -> T {
    field.replace('_', "").parse().unwrap_or_else(|_| panic!("bad number {field:?}"))
}
