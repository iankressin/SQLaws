use std::fs;
use std::io;
use std::path::Path;

pub(crate) fn check(members: &[String], violations: &mut Vec<String>) -> io::Result<()> {
    let text = fs::read_to_string("CODEOWNERS")
        .map_err(|e| io::Error::other(format!("CODEOWNERS: {e}")))?;
    let mut patterns = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line_no = index + 1;
        let mut parts = line.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            violations.push(format!("CODEOWNERS:{line_no}: entry `{pattern}` has no owner"));
            continue;
        }
        validate_pattern(pattern, line_no, violations)?;
        patterns.push(pattern.to_owned());
    }
    check_member_coverage(members, &patterns, violations);
    Ok(())
}

fn validate_pattern(pattern: &str, line_no: usize, violations: &mut Vec<String>) -> io::Result<()> {
    let trimmed = pattern.trim_start_matches('/');
    if trimmed.contains("**") {
        return Ok(());
    }
    if !trimmed.contains('*') {
        let target = trimmed.trim_end_matches('/');
        if !Path::new(target).exists() {
            violations.push(format!(
                "CODEOWNERS:{line_no}: path `{pattern}` does not match any existing file or directory"
            ));
        }
        return Ok(());
    }
    if !glob_matches_any(trimmed)? {
        violations.push(format!(
            "CODEOWNERS:{line_no}: glob `{pattern}` does not match any existing file or directory"
        ));
    }
    Ok(())
}

fn glob_matches_any(pattern: &str) -> io::Result<bool> {
    let segments: Vec<&str> = pattern.trim_end_matches('/').split('/').collect();
    match_segments(Path::new("."), &segments)
}

fn match_segments(dir: &Path, segments: &[&str]) -> io::Result<bool> {
    let Some((&first, rest)) = segments.split_first() else {
        return Ok(dir.exists());
    };
    if !first.contains('*') {
        let next = dir.join(first);
        if !next.exists() {
            return Ok(false);
        }
        return match_segments(&next, rest);
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(false);
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if segment_matches(first, name_str) && match_segments(&entry.path(), rest)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn segment_matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let Some((&first, tail)) = parts.split_first() else {
        return pattern == text;
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let Some((&last, middle)) = tail.split_last() else {
        return rest.is_empty();
    };
    for piece in middle {
        let Some(pos) = rest.find(piece) else {
            return false;
        };
        let Some(after) = rest.get(pos + piece.len()..) else {
            return false;
        };
        rest = after;
    }
    rest.ends_with(last)
}

fn check_member_coverage(members: &[String], patterns: &[String], violations: &mut Vec<String>) {
    for member in members {
        let manifest = format!("{member}/Cargo.toml");
        let covered = patterns.iter().any(|pattern| pattern_covers(pattern, &manifest));
        if !covered {
            violations.push(format!(
                "CODEOWNERS: workspace manifest `{manifest}` is not covered by any CODEOWNERS rule"
            ));
        }
    }
}

fn pattern_covers(pattern: &str, path: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let dir_only = pattern.ends_with('/');
    let trimmed = pattern.trim_start_matches('/').trim_end_matches('/');
    let pattern_segments: Vec<&str> = trimmed.split('/').collect();
    let target_segments: Vec<&str> = path.split('/').collect();
    if trimmed.contains("**") {
        return match_double_star(&pattern_segments, &target_segments);
    }
    if dir_only || (pattern_segments.len() < target_segments.len() && Path::new(trimmed).is_dir()) {
        return pattern_segments.len() < target_segments.len()
            && pattern_segments
                .iter()
                .zip(target_segments.iter())
                .all(|(pat, actual)| segment_matches(pat, actual));
    }
    pattern_segments.len() == target_segments.len()
        && pattern_segments
            .iter()
            .zip(target_segments.iter())
            .all(|(pat, actual)| segment_matches(pat, actual))
}

fn match_double_star(pattern: &[&str], target: &[&str]) -> bool {
    let Some((&first, rest_pat)) = pattern.split_first() else {
        return target.is_empty();
    };
    if first == "**" {
        if rest_pat.is_empty() {
            return true;
        }
        return (0..=target.len()).any(|skip| {
            target.get(skip..).is_some_and(|suffix| match_double_star(rest_pat, suffix))
        });
    }
    let Some((&head, rest_target)) = target.split_first() else {
        return false;
    };
    segment_matches(first, head) && match_double_star(rest_pat, rest_target)
}
