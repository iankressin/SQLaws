use ls_types::{
    Position, Range, SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions,
};
use sqlws_frontend::{DirectivePlacement, DirectiveTokenKind};

use crate::position;
use crate::session::Document;

pub(crate) fn options() -> SemanticTokensOptions {
    SemanticTokensOptions {
        legend: SemanticTokensLegend {
            token_types: vec![
                SemanticTokenType::KEYWORD,
                SemanticTokenType::FUNCTION,
                SemanticTokenType::VARIABLE,
                SemanticTokenType::PARAMETER,
                SemanticTokenType::OPERATOR,
                SemanticTokenType::NUMBER,
            ],
            token_modifiers: Vec::new(),
        },
        full: Some(SemanticTokensFullOptions::Bool(true)),
        ..SemanticTokensOptions::default()
    }
}

fn token_type(kind: DirectiveTokenKind) -> u32 {
    match kind {
        DirectiveTokenKind::Directive | DirectiveTokenKind::Boolean => 0,
        DirectiveTokenKind::LawName => 1,
        DirectiveTokenKind::Identifier => 2,
        DirectiveTokenKind::Option => 3,
        DirectiveTokenKind::Operator => 4,
        DirectiveTokenKind::Number => 5,
    }
}

pub(crate) fn tokens(doc: &Document) -> SemanticTokens {
    let mut cursor = position::Cursor::default();
    let mut previous = Range::default();
    let mut data = Vec::new();
    for line in &doc.analysis.lines {
        if line.placement != DirectivePlacement::Header {
            continue;
        }
        for token in &line.tokens {
            let Some(range) = cursor.range(&doc.text, token.span) else { continue };
            if range.start < previous.end
                || range.start.line != range.end.line
                || range.start >= range.end
            {
                continue;
            }
            data.push(encode(previous.start, range, token.kind));
            previous = range;
        }
    }
    SemanticTokens { result_id: None, data }
}

fn encode(previous: Position, range: Range, kind: DirectiveTokenKind) -> SemanticToken {
    let delta_line = range.start.line - previous.line;
    let origin = if delta_line == 0 { previous.character } else { 0 };
    SemanticToken {
        delta_line,
        delta_start: range.start.character - origin,
        length: range.end.character - range.start.character,
        token_type: token_type(kind),
        token_modifiers_bitset: 0,
    }
}
