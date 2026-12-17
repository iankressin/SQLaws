use std::fmt::Write as _;

use ls_types::{
    CompletionItem, CompletionItemKind, Hover, HoverContents, InsertTextFormat, MarkupContent,
    MarkupKind, Position, Range, TextEdit,
};
use sqlws_frontend::{
    DirectiveHelp, DirectiveKind, DirectiveLine, DirectivePlacement, DirectiveTokenKind, TextSpan,
};

use crate::session::Document;
use crate::{position, results};

fn header(doc: &Document, at: Position) -> Option<(&DirectiveLine, usize)> {
    let cursor = position::offset(&doc.text, at)?;
    let line = doc.analysis.lines.iter().find(|line| {
        line.placement == DirectivePlacement::Header
            && cursor.checked_sub(line.span.offset).is_some_and(|column| column <= line.span.len)
    })?;
    Some((line, cursor))
}

fn law_name(line: &DirectiveLine) -> Option<TextSpan> {
    let token = line.tokens.get(1)?;
    (token.kind == DirectiveTokenKind::LawName).then_some(token.span)
}

pub(crate) fn complete(
    doc: &Document,
    at: Position,
    catalog: &[DirectiveHelp],
    snippets: bool,
) -> Vec<CompletionItem> {
    let Some((line, cursor)) = header(doc, at) else { return Vec::new() };
    let Some(head) = line.tokens.first() else { return Vec::new() };
    let tail = head.span.offset + head.span.len;
    if cursor <= tail {
        let Some(range) = position::range(&doc.text, head.span) else { return Vec::new() };
        let Some(prefix) = doc.text.get(head.span.offset..cursor) else { return Vec::new() };
        return ["@law", "@bound"]
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .map(|name| CompletionItem {
                label: name.to_owned(),
                kind: Some(CompletionItemKind::KEYWORD),
                text_edit: Some(TextEdit::new(range, name.to_owned()).into()),
                ..CompletionItem::default()
            })
            .collect();
    }
    if line.kind != Some(DirectiveKind::Law) {
        return Vec::new();
    }
    let word = law_name(line).unwrap_or(TextSpan { offset: cursor, len: 0 });
    let end = word.offset + word.len;
    let Some(gap) = doc.text.get(tail..word.offset) else { return Vec::new() };
    if cursor > end || !gap.trim_matches([' ', '\t']).is_empty() {
        return Vec::new();
    }
    let Some(prefix) = doc.text.get(word.offset..cursor) else { return Vec::new() };
    let Some(range) = position::range(&doc.text, word) else { return Vec::new() };
    let Some(rest) = doc.text.get(end..line.span.offset + line.span.len) else { return Vec::new() };
    let style = if rest.trim_start().starts_with('(') {
        LawInsertStyle::NameOnly
    } else if snippets {
        LawInsertStyle::Snippet
    } else {
        LawInsertStyle::Example
    };
    catalog
        .iter()
        .filter(|item| item.name.as_str().starts_with(prefix))
        .map(|item| law_item(item, range, style))
        .collect()
}

#[derive(Clone, Copy)]
enum LawInsertStyle {
    NameOnly,
    Snippet,
    Example,
}

fn law_item(item: &DirectiveHelp, range: Range, style: LawInsertStyle) -> CompletionItem {
    let (text, format) = match style {
        LawInsertStyle::NameOnly => (item.name.to_string(), InsertTextFormat::PLAIN_TEXT),
        LawInsertStyle::Snippet => snippet(item).map_or_else(
            || (item.example.clone(), InsertTextFormat::PLAIN_TEXT),
            |text| (text, InsertTextFormat::SNIPPET),
        ),
        LawInsertStyle::Example => (item.example.clone(), InsertTextFormat::PLAIN_TEXT),
    };
    CompletionItem {
        label: item.name.to_string(),
        kind: Some(CompletionItemKind::FUNCTION),
        detail: Some(item.signature.clone()),
        insert_text_format: Some(format),
        text_edit: Some(TextEdit::new(range, text).into()),
        ..CompletionItem::default()
    }
}

fn snippet(item: &DirectiveHelp) -> Option<String> {
    let mut text = String::new();
    let mut start = 0;
    for (index, span) in item.arguments.iter().enumerate() {
        text.push_str(item.example.get(start..span.offset)?);
        start = span.offset.checked_add(span.len)?;
        let name = item.example.get(span.offset..start)?;
        write!(text, "${{{}:{name}}}", index + 1).ok()?;
    }
    text.push_str(item.example.get(start..)?);
    Some(text)
}

pub(crate) fn hover(doc: &Document, at: Position, catalog: &[DirectiveHelp]) -> Option<Hover> {
    let (line, _) = header(doc, at)?;
    let (signature, meaning, example) = match line.kind? {
        DirectiveKind::Bound => (
            "-- @bound N".to_owned(),
            "Set a positive row limit per input table.",
            "-- @bound 3".to_owned(),
        ),
        DirectiveKind::Law => {
            let span = law_name(line)?;
            let name = doc.text.get(span.offset..span.offset + span.len)?;
            let item = catalog.iter().find(|item| item.name.as_str() == name)?;
            (
                format!("-- @law {}", item.signature),
                item.meaning,
                format!("-- @law {}", item.example),
            )
        }
    };
    let (kind, mut value) = if doc.markdown {
        let block = code_block(&example, "sql");
        (MarkupKind::Markdown, format!("`{signature}`\n\n{meaning}\n\nExample\n\n{block}"))
    } else {
        let meaning = meaning.replace('`', "");
        (MarkupKind::PlainText, format!("{signature}\n\n{meaning}\n\nExample\n{example}"))
    };
    if let Some(result) = results::verdict(doc, line.span.offset) {
        let result = if doc.markdown { code_block(&result, "") } else { result };
        value.push_str("\n\n");
        value.push_str(&result);
    }
    Some(Hover {
        range: Some(position::range(&doc.text, line.span)?),
        contents: HoverContents::Markup(MarkupContent { kind, value }),
    })
}

pub(crate) fn code_block(text: &str, language: &str) -> String {
    let longest = text.split(|ch| ch != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}{language}\n{text}\n{fence}")
}
