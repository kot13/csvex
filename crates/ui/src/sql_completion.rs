//! SQL completion for the query console.
//!
//! The expensive part — the schema catalog — is fetched by the engine ahead of
//! time. Everything here runs on the UI thread against an in-memory catalog and
//! a small, purpose-built SQL lexer. The planner is deliberately independent of
//! GPUI so its rules can be tested without a window.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use csvx_engine::sql::quote_ident;
use csvx_engine::{Catalog, CatalogTable};
use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt};
use gpui_kit::{App, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Range as LspRange, TextEdit,
};
use rust_i18n::t;

/// Shared by the editor and the workspace; the workspace swaps the catalog in
/// after a refresh without rebuilding the editor.
pub(crate) struct SqlCompletionProvider {
    catalog: RefCell<Arc<Catalog>>,
    source_table: RefCell<Option<String>>,
}

impl SqlCompletionProvider {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            catalog: RefCell::new(Arc::new(Catalog::default())),
            source_table: RefCell::new(None),
        })
    }

    pub(crate) fn set_catalog(&self, catalog: Arc<Catalog>) {
        *self.catalog.borrow_mut() = catalog;
    }

    pub(crate) fn set_source_table(&self, table: Option<String>) {
        *self.source_table.borrow_mut() = table;
    }
}

impl CompletionProvider for SqlCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let document = text.to_string();
        let catalog = self.catalog.borrow().clone();
        let source_table = self.source_table.borrow().clone();
        let suggestions = plan(&document, offset, &catalog, source_table.as_deref());
        let items = suggestions
            .into_iter()
            .map(|suggestion| CompletionItem {
                label: suggestion.label,
                kind: Some(suggestion.kind),
                detail: Some(suggestion.detail),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range: LspRange {
                        start: text.offset_to_position(suggestion.replace.start),
                        end: text.offset_to_position(suggestion.replace.end),
                    },
                    new_text: suggestion.insert,
                })),
                ..Default::default()
            })
            .collect();
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.' | ',' | ' '))
    }
}

/// A completion candidate before it becomes an LSP `CompletionItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Suggestion {
    label: String,
    insert: String,
    detail: String,
    kind: CompletionItemKind,
    replace: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    label: String,
    insert: String,
    detail: String,
    kind: CompletionItemKind,
    match_text: String,
    priority: u8,
    source: bool,
}

struct Relations {
    relations: Vec<Relation>,
    /// Lower-case alias/table name -> lower-case table name.
    aliases: HashMap<String, String>,
    /// CTE names, offered as relations but without inferred columns.
    ctes: Vec<String>,
}

#[derive(Debug, Clone)]
struct Relation {
    table: String,
    alias: Option<String>,
}

impl Relations {
    fn new() -> Self {
        Self {
            relations: Vec::new(),
            aliases: HashMap::new(),
            ctes: Vec::new(),
        }
    }

    fn add(&mut self, table: &str, alias: Option<&str>) {
        let key = table.to_lowercase();
        self.relations.push(Relation {
            table: table.to_string(),
            alias: alias.map(str::to_string),
        });
        self.aliases.insert(key.clone(), key.clone());
        if let Some(alias) = alias {
            self.aliases.insert(alias.to_lowercase(), key);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextKind {
    Statement,
    Tables,
    Columns,
    OrderBy,
    None,
}

/// Build the completion list for `caret` in `text`.
fn plan(
    text: &str,
    caret: usize,
    catalog: &Catalog,
    source_table: Option<&str>,
) -> Vec<Suggestion> {
    let caret = caret.min(text.len());
    let Some(statement) = statement_range(text, caret) else {
        return Vec::new();
    };
    if caret < statement.start || caret > statement.end {
        return Vec::new();
    }

    let tokens = tokenize(&text[statement.clone()], statement.start);
    let (prefix, prefix_start, qualifier) = prefix_at(text, caret);
    let context = if qualifier.is_some() {
        ContextKind::Columns
    } else {
        context_kind(&tokens, prefix_start, caret)
    };
    let relations = analyze_relations(&tokens, catalog);

    let mut candidates = match context {
        ContextKind::Tables => table_candidates(catalog, &relations),
        ContextKind::Columns | ContextKind::OrderBy => column_candidates(
            catalog,
            &relations,
            source_table,
            qualifier.as_deref(),
            context,
        ),
        ContextKind::Statement => keyword_candidates(statement_keywords(), 0),
        ContextKind::None if !prefix.is_empty() => {
            keyword_candidates(clause_keywords().chain(expression_keywords()), 3)
        }
        ContextKind::None => Vec::new(),
    };

    // A qualifier is a strong signal: only that relation's columns are useful.
    if qualifier.is_some() {
        candidates.retain(|candidate| candidate.kind == CompletionItemKind::FIELD);
    }

    let query = prefix.to_lowercase();
    let mut scored: Vec<(i32, Candidate)> = candidates
        .into_iter()
        .filter_map(|candidate| {
            match_score(&query, &candidate.match_text).map(|score| (score, candidate))
        })
        .collect();
    scored.sort_by(|(left_score, left), (right_score, right)| {
        left_score
            .cmp(right_score)
            .then_with(|| left.priority.cmp(&right.priority))
            .then_with(|| (!left.source).cmp(&(!right.source)))
            .then_with(|| left.label.to_lowercase().cmp(&right.label.to_lowercase()))
            .then_with(|| left.label.cmp(&right.label))
    });

    let mut seen = HashSet::new();
    scored
        .into_iter()
        .filter_map(|(_, candidate)| {
            if !seen.insert((
                candidate.insert.to_lowercase(),
                candidate.label.to_lowercase(),
            )) {
                return None;
            }
            Some(Suggestion {
                label: candidate.label,
                insert: candidate.insert,
                detail: candidate.detail,
                kind: candidate.kind,
                replace: prefix_start..caret,
            })
        })
        .take(50)
        .collect()
}

fn table_candidates(catalog: &Catalog, relations: &Relations) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = catalog
        .tables
        .iter()
        .map(|table| {
            let insert = quote_if_needed(&table.name);
            Candidate {
                label: insert.clone(),
                insert,
                detail: if table.title.is_empty() {
                    table.name.clone()
                } else {
                    table.title.clone()
                },
                kind: CompletionItemKind::CLASS,
                match_text: table.name.to_lowercase(),
                priority: 0,
                source: false,
            }
        })
        .collect();

    for cte in &relations.ctes {
        let insert = quote_if_needed(cte);
        candidates.push(Candidate {
            label: insert.clone(),
            insert,
            detail: t!("sql.completion.cte").to_string(),
            kind: CompletionItemKind::CLASS,
            match_text: cte.to_lowercase(),
            priority: 0,
            source: false,
        });
    }
    candidates
}

fn column_candidates(
    catalog: &Catalog,
    relations: &Relations,
    source_table: Option<&str>,
    qualifier: Option<&str>,
    context: ContextKind,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();

    if let Some(qualifier) = qualifier {
        let table_name = relations
            .aliases
            .get(&qualifier.to_lowercase())
            .cloned()
            .unwrap_or_else(|| qualifier.to_lowercase());
        if let Some(table) = find_table(catalog, &table_name) {
            push_column_candidates(&mut candidates, table);
        } else if relations
            .ctes
            .iter()
            .any(|cte| cte.eq_ignore_ascii_case(&table_name))
        {
            // A CTE's columns are intentionally not inferred.
        }
        return candidates;
    }

    let mut tables: Vec<(&CatalogTable, Option<&str>)> = relations
        .relations
        .iter()
        .filter_map(|relation| {
            find_table(catalog, &relation.table).map(|table| (table, relation.alias.as_deref()))
        })
        .collect();
    if tables.is_empty()
        && relations.relations.is_empty()
        && let Some(source) = source_table
        && let Some(table) = find_table(catalog, source)
    {
        tables.push((table, None));
    }

    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (table, _) in &tables {
        for column in &table.columns {
            *by_name.entry(column.name.to_lowercase()).or_default() += 1;
        }
    }

    let mut seen = HashSet::new();
    for (table, alias) in &tables {
        for column in &table.columns {
            let duplicates = by_name
                .get(&column.name.to_lowercase())
                .is_some_and(|owners| *owners > 1);
            let qualified = if duplicates {
                format!(
                    "{}.{}",
                    quote_if_needed(alias.unwrap_or(&table.name)),
                    quote_if_needed(&column.name)
                )
            } else {
                quote_if_needed(&column.name)
            };
            if !seen.insert(qualified.to_lowercase()) {
                continue;
            }
            candidates.push(Candidate {
                label: qualified.clone(),
                insert: qualified,
                detail: column_detail(&column.duck_type, duplicates.then_some(*table)),
                kind: CompletionItemKind::FIELD,
                match_text: column.name.to_lowercase(),
                priority: 0,
                source: source_table.is_some_and(|source| source.eq_ignore_ascii_case(&table.name)),
            });
        }
    }

    match context {
        ContextKind::Columns => {
            candidates.extend(function_candidates(2));
            candidates.extend(keyword_candidates(expression_keywords(), 3));
        }
        ContextKind::OrderBy => {
            candidates.extend(keyword_candidates(order_keywords(), 1));
            candidates.extend(function_candidates(3));
        }
        _ => {}
    }
    candidates
}

fn push_column_candidates(candidates: &mut Vec<Candidate>, table: &CatalogTable) {
    for column in &table.columns {
        let insert = quote_if_needed(&column.name);
        candidates.push(Candidate {
            label: insert.clone(),
            insert,
            detail: column_detail(&column.duck_type, None),
            kind: CompletionItemKind::FIELD,
            match_text: column.name.to_lowercase(),
            priority: 0,
            source: false,
        });
    }
}

fn column_detail(duck_type: &str, table: Option<&CatalogTable>) -> String {
    match table {
        Some(table) if !table.title.is_empty() => format!("{duck_type} · {}", table.title),
        _ => duck_type.to_string(),
    }
}

fn find_table<'a>(catalog: &'a Catalog, name: &str) -> Option<&'a CatalogTable> {
    catalog
        .tables
        .iter()
        .find(|table| table.name.eq_ignore_ascii_case(name))
}

fn function_candidates(priority: u8) -> Vec<Candidate> {
    FUNCTIONS
        .iter()
        .map(|(name, signature)| {
            let label = format!("{name}(");
            Candidate {
                label: label.clone(),
                insert: label,
                detail: format!("{} · {signature}", t!("sql.completion.function")),
                kind: CompletionItemKind::FUNCTION,
                match_text: name.to_lowercase(),
                priority,
                source: false,
            }
        })
        .collect()
}

fn keyword_candidates<'a>(
    keywords: impl IntoIterator<Item = &'a str>,
    priority: u8,
) -> Vec<Candidate> {
    keywords
        .into_iter()
        .map(|keyword| Candidate {
            label: keyword.to_string(),
            insert: keyword.to_string(),
            detail: t!("sql.completion.keyword").to_string(),
            kind: CompletionItemKind::KEYWORD,
            match_text: keyword.to_lowercase(),
            priority,
            source: false,
        })
        .collect()
}

fn statement_keywords() -> impl Iterator<Item = &'static str> {
    STARTERS.iter().copied()
}

fn clause_keywords() -> impl Iterator<Item = &'static str> {
    [
        "SELECT",
        "FROM",
        "WHERE",
        "GROUP BY",
        "HAVING",
        "ORDER BY",
        "LIMIT",
        "OFFSET",
        "JOIN",
        "LEFT JOIN",
        "RIGHT JOIN",
        "FULL JOIN",
        "INNER JOIN",
        "ON",
        "USING",
        "AS",
        "UNION",
        "UNION ALL",
        "EXCEPT",
        "INTERSECT",
        "SET",
        "VALUES",
        "RETURNING",
    ]
    .into_iter()
}

fn expression_keywords() -> impl Iterator<Item = &'static str> {
    [
        "AND",
        "OR",
        "NOT",
        "NULL",
        "IS NULL",
        "IS NOT NULL",
        "IN",
        "BETWEEN",
        "LIKE",
        "EXISTS",
        "CASE",
        "WHEN",
        "THEN",
        "ELSE",
        "END",
        "DISTINCT",
        "ALL",
    ]
    .into_iter()
}

fn order_keywords() -> impl Iterator<Item = &'static str> {
    ["ASC", "DESC", "NULLS FIRST", "NULLS LAST", "FIRST", "LAST"].into_iter()
}

const FUNCTIONS: &[(&str, &str)] = &[
    ("COUNT", "count(* | expr)"),
    ("SUM", "sum(expr)"),
    ("AVG", "avg(expr)"),
    ("MIN", "min(expr)"),
    ("MAX", "max(expr)"),
    ("ROUND", "round(value, digits)"),
    ("ABS", "abs(value)"),
    ("COALESCE", "coalesce(a, b, …)"),
    ("CAST", "cast(value AS type)"),
    ("LOWER", "lower(text)"),
    ("UPPER", "upper(text)"),
    ("LENGTH", "length(text)"),
    ("SUBSTR", "substr(text, start, length)"),
    ("TRIM", "trim(text)"),
    ("REPLACE", "replace(text, from, to)"),
    ("CONCAT", "concat(a, b, …)"),
    ("DATE_TRUNC", "date_trunc(part, date)"),
    ("DATE_DIFF", "date_diff(part, start, end)"),
    ("STRFTIME", "strftime(date, format)"),
    ("NOW", "now()"),
    ("ROW_NUMBER", "row_number() OVER (…)"),
    ("RANK", "rank() OVER (…)"),
    ("DENSE_RANK", "dense_rank() OVER (…)"),
    ("LAG", "lag(expr, offset) OVER (…)"),
    ("LEAD", "lead(expr, offset) OVER (…)"),
    ("APPROX_COUNT_DISTINCT", "approx_count_distinct(expr)"),
];

const STARTERS: &[&str] = &[
    "SELECT",
    "WITH",
    "EXPLAIN",
    "DESCRIBE",
    "SUMMARIZE",
    "CREATE",
    "INSERT",
    "UPDATE",
    "DELETE",
    "DROP",
    "ALTER",
    "COPY",
];

fn context_kind(tokens: &[Token], prefix_start: usize, caret: usize) -> ContextKind {
    let before: Vec<&Token> = tokens
        .iter()
        .filter(|token| token.end <= prefix_start && token.start < caret)
        .collect();

    let mut kind = ContextKind::Statement;
    let mut verb = before
        .iter()
        .find(|token| token.kind == TokenKind::Word)
        .map(|token| token.text.to_uppercase());

    for token in &before {
        if token.kind == TokenKind::Word {
            let word = token.text.to_uppercase();
            match word.as_str() {
                "SELECT" => kind = ContextKind::Columns,
                "FROM" => kind = ContextKind::Tables,
                "JOIN" => kind = ContextKind::Tables,
                "WHERE" | "HAVING" | "ON" | "SET" => kind = ContextKind::Columns,
                "GROUP" => kind = ContextKind::Columns,
                "ORDER" => kind = ContextKind::OrderBy,
                "UPDATE" | "INTO" | "COPY" => kind = ContextKind::Tables,
                "TABLE" => {
                    kind = if matches!(verb.as_deref(), Some("DROP" | "ALTER")) {
                        ContextKind::Tables
                    } else {
                        ContextKind::None
                    }
                }
                "VALUES" | "LIMIT" | "OFFSET" => kind = ContextKind::None,
                "UNION" | "EXCEPT" | "INTERSECT" => kind = ContextKind::Statement,
                "WITH" => {
                    kind = ContextKind::Statement;
                    verb = Some("WITH".into());
                }
                "DESCRIBE" | "SUMMARIZE" => kind = ContextKind::Tables,
                _ => {}
            }
        }
    }

    let last = before.last().map(|token| token.kind);
    let last_word = before
        .last()
        .filter(|token| token.kind == TokenKind::Word)
        .map(|token| token.text.to_uppercase());

    match kind {
        ContextKind::Tables => {
            let show = matches!(
                last,
                Some(TokenKind::Comma) | Some(TokenKind::LParen) | Some(TokenKind::Operator)
            ) || last_word.as_deref().is_some_and(|word| {
                matches!(
                    word,
                    "FROM"
                        | "JOIN"
                        | "UPDATE"
                        | "INTO"
                        | "COPY"
                        | "TABLE"
                        | "DESCRIBE"
                        | "SUMMARIZE"
                )
            });
            if show {
                ContextKind::Tables
            } else {
                ContextKind::None
            }
        }
        ContextKind::OrderBy => {
            let restarted = matches!(
                last,
                Some(TokenKind::Comma) | Some(TokenKind::LParen) | Some(TokenKind::Operator)
            );
            if !restarted
                && last_word
                    .as_deref()
                    .is_some_and(|word| matches!(word, "ASC" | "DESC" | "FIRST" | "LAST"))
            {
                ContextKind::None
            } else {
                ContextKind::OrderBy
            }
        }
        ContextKind::Columns => {
            let show = matches!(
                last,
                Some(TokenKind::Comma) | Some(TokenKind::LParen) | Some(TokenKind::Operator)
            ) || last_word.as_deref().is_some_and(|word| {
                matches!(
                    word,
                    "SELECT"
                        | "WHERE"
                        | "HAVING"
                        | "ON"
                        | "SET"
                        | "GROUP"
                        | "ORDER"
                        | "BY"
                        | "DISTINCT"
                        | "AND"
                        | "OR"
                        | "NOT"
                )
            });
            if show { kind } else { ContextKind::None }
        }
        ContextKind::Statement => {
            let show = before.is_empty()
                || last_word.as_deref().is_some_and(|word| {
                    matches!(word, "EXPLAIN" | "UNION" | "EXCEPT" | "INTERSECT" | "ALL")
                });
            if show {
                ContextKind::Statement
            } else {
                ContextKind::None
            }
        }
        ContextKind::None => ContextKind::None,
    }
}

fn match_score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    if text == query {
        return Some(0);
    }
    if text.starts_with(query) {
        return Some(1);
    }
    if text
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .any(|word| word.starts_with(query))
    {
        return Some(2);
    }
    if text.contains(query) {
        return Some(3);
    }
    if is_subsequence(query, text) {
        return Some(4);
    }
    None
}

fn is_subsequence(query: &str, text: &str) -> bool {
    let mut query = query.chars();
    let mut next = query.next();
    for ch in text.chars() {
        if Some(ch) == next {
            next = query.next();
            if next.is_none() {
                return true;
            }
        }
    }
    next.is_none()
}

fn quote_if_needed(name: &str) -> String {
    let simple = name
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if simple && !is_reserved(name) {
        name.to_string()
    } else {
        quote_ident(name)
    }
}

fn is_reserved(name: &str) -> bool {
    STARTERS
        .iter()
        .copied()
        .chain(clause_keywords())
        .chain(expression_keywords())
        .chain(order_keywords())
        .any(|keyword| keyword.eq_ignore_ascii_case(name))
}

/// Returns `(prefix, prefix_start, qualifier)` at `caret`.
fn prefix_at(text: &str, caret: usize) -> (String, usize, Option<String>) {
    let mut start = caret;
    while start > 0 {
        let ch = text[..start].chars().next_back().expect("utf-8 boundary");
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    let prefix = text[start..caret].to_string();

    let mut before = start;
    while before > 0 {
        let ch = text[..before].chars().next_back().expect("utf-8 boundary");
        if ch.is_whitespace() {
            before -= ch.len_utf8();
        } else {
            break;
        }
    }
    let qualifier = if before > 0 && text[..before].ends_with('.') {
        let dot = before - 1;
        parse_identifier_backwards(text, dot).map(|name| name.to_lowercase())
    } else {
        None
    };
    (prefix, start, qualifier)
}

fn parse_identifier_backwards(text: &str, before: usize) -> Option<String> {
    let mut end = before;
    while end > 0 {
        let ch = text[..end].chars().next_back().expect("utf-8 boundary");
        if ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    if text[..end].ends_with('"') {
        let mut start = end - 1;
        while start > 0 {
            let ch = text[..start].chars().next_back()?;
            start -= ch.len_utf8();
            if ch == '"' {
                if start > 0 && text[..start].ends_with('"') {
                    start -= 1;
                    continue;
                }
                return Some(text[start + ch.len_utf8()..end - 1].replace("\"\"", "\""));
            }
        }
        return None;
    }
    let mut start = end;
    while start > 0 {
        let ch = text[..start].chars().next_back().expect("utf-8 boundary");
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then(|| text[start..end].to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    QuotedIdent,
    Number,
    Dot,
    Comma,
    LParen,
    RParen,
    Semicolon,
    Operator,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
    start: usize,
    end: usize,
}

fn tokenize(text: &str, base: usize) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let ch = text[i..].chars().next().expect("utf-8 boundary");
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if text[i..].starts_with("--") {
            i = text[i..].find('\n').map_or(text.len(), |offset| i + offset);
            continue;
        }
        if text[i..].starts_with("/*") {
            i = text[i + 2..]
                .find("*/")
                .map_or(text.len(), |offset| i + 2 + offset + 2);
            continue;
        }
        if ch == '\'' {
            i = quoted_end(text, i, '\'');
            continue;
        }
        if ch == '"' {
            let end = quoted_end(text, i, '"');
            let inner = &text[i + 1..end.saturating_sub(1).max(i + 1)];
            tokens.push(Token {
                kind: TokenKind::QuotedIdent,
                text: inner.replace("\"\"", "\""),
                start: base + i,
                end: base + end,
            });
            i = end;
            continue;
        }
        if ch == '$'
            && let Some(end) = dollar_quoted_end(text, i)
        {
            i = end;
            continue;
        }
        if ch.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < text.len() {
                let next = text[i..].chars().next().expect("utf-8 boundary");
                if next.is_ascii_digit() {
                    i += 1;
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokenKind::Number,
                text: text[start..i].to_string(),
                start: base + start,
                end: base + i,
            });
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            i += ch.len_utf8();
            while i < text.len() {
                let next = text[i..].chars().next().expect("utf-8 boundary");
                if next.is_alphanumeric() || next == '_' || next == '$' {
                    i += next.len_utf8();
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokenKind::Word,
                text: text[start..i].to_string(),
                start: base + start,
                end: base + i,
            });
            continue;
        }
        let (kind, len) = match ch {
            '.' => (TokenKind::Dot, 1),
            ',' => (TokenKind::Comma, 1),
            '(' => (TokenKind::LParen, 1),
            ')' => (TokenKind::RParen, 1),
            ';' => (TokenKind::Semicolon, 1),
            _ => (TokenKind::Operator, ch.len_utf8()),
        };
        tokens.push(Token {
            kind,
            text: ch.to_string(),
            start: base + i,
            end: base + i + len,
        });
        i += len;
    }
    tokens
}

fn quoted_end(text: &str, start: usize, quote: char) -> usize {
    let mut i = start + quote.len_utf8();
    while i < text.len() {
        let ch = text[i..].chars().next().expect("utf-8 boundary");
        i += ch.len_utf8();
        if ch == quote {
            if text[i..].starts_with(quote) {
                i += quote.len_utf8();
            } else {
                return i;
            }
        }
    }
    text.len()
}

fn dollar_quoted_end(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start + 1..];
    let tag_len = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .map(char::len_utf8)
        .sum::<usize>();
    if !rest[tag_len..].starts_with('$') {
        return None;
    }
    let delimiter = &text[start..start + 1 + tag_len + 1];
    let content_start = start + delimiter.len();
    text[content_start..]
        .find(delimiter)
        .map(|offset| content_start + offset + delimiter.len())
}

/// Semicolon-delimited statement containing `caret`, or `None` when the caret
/// is inside a string, comment or quoted identifier.
fn statement_range(text: &str, caret: usize) -> Option<Range<usize>> {
    let mut i = 0;
    let mut start = 0;
    let mut end = text.len();
    let mut found_end = false;
    while i < text.len() {
        if text[i..].starts_with("--") {
            let terminated = text[i..].find('\n').is_some();
            let next = text[i..].find('\n').map_or(text.len(), |offset| i + offset);
            if caret_in_span(caret, i, next, text.len(), terminated) {
                return None;
            }
            i = next;
            continue;
        }
        if text[i..].starts_with("/*") {
            let terminated = text[i + 2..].find("*/").is_some();
            let next = text[i + 2..]
                .find("*/")
                .map_or(text.len(), |offset| i + 2 + offset + 2);
            if caret_in_span(caret, i, next, text.len(), terminated) {
                return None;
            }
            i = next;
            continue;
        }
        let ch = text[i..].chars().next().expect("utf-8 boundary");
        if ch == '\'' || ch == '"' {
            let next = quoted_end(text, i, ch);
            let terminated = text[..next].ends_with(ch);
            if caret_in_span(caret, i, next, text.len(), terminated) {
                return None;
            }
            i = next;
            continue;
        }
        if ch == '$'
            && let Some(next) = dollar_quoted_end(text, i)
        {
            let terminated = text[..next].ends_with('$');
            if caret_in_span(caret, i, next, text.len(), terminated) {
                return None;
            }
            i = next;
            continue;
        }
        if ch == ';' {
            if i < caret {
                start = i + 1;
            } else if !found_end {
                end = i;
                found_end = true;
            }
        }
        i += ch.len_utf8();
    }
    Some(start..end)
}

fn caret_in_span(
    caret: usize,
    start: usize,
    end: usize,
    text_len: usize,
    terminated: bool,
) -> bool {
    caret > start && (caret < end || (caret == end && end == text_len && !terminated))
}

fn analyze_relations(tokens: &[Token], catalog: &Catalog) -> Relations {
    let mut relations = Relations::new();
    let mut depth = 0usize;
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => depth = depth.saturating_sub(1),
            TokenKind::Word if depth == 0 => {
                let word = tokens[i].text.to_uppercase();
                if word == "WITH" {
                    i = collect_ctes(tokens, i + 1, &mut relations);
                    continue;
                }
                if matches!(word.as_str(), "FROM" | "JOIN" | "UPDATE" | "INTO" | "COPY")
                    && let Some((relation, next)) = parse_relation(tokens, i + 1, catalog)
                {
                    if let Some(alias) = relation.1.as_deref() {
                        relations.add(&relation.0, Some(alias));
                    } else {
                        relations.add(&relation.0, None);
                    }
                    i = next;
                    if word == "FROM" {
                        while i < tokens.len() && tokens[i].kind == TokenKind::Comma {
                            if let Some((relation, next)) = parse_relation(tokens, i + 1, catalog) {
                                if let Some(alias) = relation.1.as_deref() {
                                    relations.add(&relation.0, Some(alias));
                                } else {
                                    relations.add(&relation.0, None);
                                }
                                i = next;
                            } else {
                                break;
                            }
                        }
                    }
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    relations
}

fn collect_ctes(tokens: &[Token], mut i: usize, relations: &mut Relations) -> usize {
    if tokens.get(i).is_some_and(|token| {
        token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case("RECURSIVE")
    }) {
        i += 1;
    }
    while i < tokens.len() {
        let Some(name) = tokens.get(i) else {
            break;
        };
        if !matches!(name.kind, TokenKind::Word | TokenKind::QuotedIdent) {
            break;
        }
        relations.ctes.push(name.text.clone());
        i += 1;
        if tokens
            .get(i)
            .is_some_and(|token| token.kind == TokenKind::LParen)
        {
            i = skip_balanced(tokens, i);
        }
        if tokens.get(i).is_some_and(|token| {
            token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case("AS")
        }) {
            i += 1;
        }
        if tokens
            .get(i)
            .is_some_and(|token| token.kind == TokenKind::LParen)
        {
            i = skip_balanced(tokens, i);
        }
        if tokens
            .get(i)
            .is_some_and(|token| token.kind == TokenKind::Comma)
        {
            i += 1;
            continue;
        }
        break;
    }
    i
}

fn skip_balanced(tokens: &[Token], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < tokens.len() {
        match tokens[i].kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

fn parse_relation(
    tokens: &[Token],
    mut i: usize,
    _catalog: &Catalog,
) -> Option<((String, Option<String>), usize)> {
    if tokens
        .get(i)
        .is_some_and(|token| token.kind == TokenKind::LParen)
    {
        // A derived table's columns are unknown; skip it rather than inventing
        // a relation with the wrong schema.
        return None;
    }

    let first = tokens.get(i)?;
    if !matches!(first.kind, TokenKind::Word | TokenKind::QuotedIdent) {
        return None;
    }
    let mut table = first.text.clone();
    i += 1;
    while tokens
        .get(i)
        .is_some_and(|token| token.kind == TokenKind::Dot)
    {
        let Some(part) = tokens.get(i + 1) else {
            break;
        };
        if !matches!(part.kind, TokenKind::Word | TokenKind::QuotedIdent) {
            break;
        }
        table = part.text.clone();
        i += 2;
    }
    if tokens
        .get(i)
        .is_some_and(|token| token.kind == TokenKind::LParen)
    {
        i = skip_balanced(tokens, i);
    }
    let alias = parse_alias(tokens, &mut i);
    Some(((table, alias), i))
}

fn parse_alias(tokens: &[Token], i: &mut usize) -> Option<String> {
    if tokens
        .get(*i)
        .is_some_and(|token| token.kind == TokenKind::Word && token.text.eq_ignore_ascii_case("AS"))
    {
        *i += 1;
        let alias = tokens.get(*i)?;
        if matches!(alias.kind, TokenKind::Word | TokenKind::QuotedIdent) {
            *i += 1;
            return Some(alias.text.clone());
        }
        return None;
    }
    let next = tokens.get(*i)?;
    if matches!(next.kind, TokenKind::Word | TokenKind::QuotedIdent) && !is_clause_word(&next.text)
    {
        *i += 1;
        return Some(next.text.clone());
    }
    None
}

fn is_clause_word(word: &str) -> bool {
    matches!(
        word.to_uppercase().as_str(),
        "ON" | "USING"
            | "WHERE"
            | "GROUP"
            | "ORDER"
            | "HAVING"
            | "LIMIT"
            | "OFFSET"
            | "JOIN"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "INNER"
            | "CROSS"
            | "NATURAL"
            | "UNION"
            | "EXCEPT"
            | "INTERSECT"
            | "SET"
            | "VALUES"
            | "RETURNING"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog {
            tables: vec![
                CatalogTable {
                    name: "ds_basic".into(),
                    title: "basic".into(),
                    temporary: false,
                    columns: vec![
                        csvx_engine::ColumnSpec {
                            name: "id".into(),
                            duck_type: "BIGINT".into(),
                        },
                        csvx_engine::ColumnSpec {
                            name: "name".into(),
                            duck_type: "VARCHAR".into(),
                        },
                        csvx_engine::ColumnSpec {
                            name: "amount".into(),
                            duck_type: "DOUBLE".into(),
                        },
                    ],
                },
                CatalogTable {
                    name: "ds_other".into(),
                    title: "other".into(),
                    temporary: false,
                    columns: vec![
                        csvx_engine::ColumnSpec {
                            name: "id".into(),
                            duck_type: "BIGINT".into(),
                        },
                        csvx_engine::ColumnSpec {
                            name: "note".into(),
                            duck_type: "VARCHAR".into(),
                        },
                    ],
                },
                CatalogTable {
                    name: "Продажи 2026".into(),
                    title: "Продажи 2026".into(),
                    temporary: false,
                    columns: vec![csvx_engine::ColumnSpec {
                        name: "total".into(),
                        duck_type: "DOUBLE".into(),
                    }],
                },
            ],
        }
    }

    fn labels(text: &str, caret: usize) -> Vec<String> {
        plan(text, caret, &catalog(), Some("ds_basic"))
            .into_iter()
            .map(|suggestion| suggestion.label)
            .collect()
    }

    fn suggestions(text: &str, caret: usize) -> Vec<Suggestion> {
        plan(text, caret, &catalog(), Some("ds_basic"))
    }

    #[test]
    fn suggests_statement_keywords() {
        let labels = labels("SEL", 3);
        assert!(labels.contains(&"SELECT".into()));
    }

    #[test]
    fn suggests_source_columns() {
        let labels = labels("SELECT ", 7);
        assert!(labels.contains(&"id".into()));
        assert!(labels.contains(&"amount".into()));
    }

    #[test]
    fn suggests_tables_after_from() {
        let labels = labels("SELECT * FROM ", 14);
        assert!(labels.contains(&"ds_basic".into()));
        assert!(labels.contains(&"ds_other".into()));
        assert!(labels.contains(&r#""Продажи 2026""#.into()));
    }

    #[test]
    fn qualifier_limits_columns() {
        let text = "SELECT b. FROM ds_basic AS b";
        let caret = text.find("b.").unwrap() + 2;
        let labels = labels(text, caret);
        assert!(labels.contains(&"name".into()));
        assert!(!labels.contains(&"note".into()));
    }

    #[test]
    fn aliases_without_as_are_resolved() {
        let text = "SELECT o. FROM ds_basic b JOIN ds_other o ON b.id = o.id";
        let caret = text.find("o.").unwrap() + 2;
        let labels = labels(text, caret);
        assert!(labels.contains(&"note".into()));
        assert!(!labels.contains(&"amount".into()));
    }

    #[test]
    fn duplicate_columns_are_qualified() {
        let labels = labels("SELECT i FROM ds_basic b JOIN ds_other o ON b.id = o.id", 8);
        assert!(labels.contains(&"b.id".into()));
        assert!(labels.contains(&"o.id".into()));
    }

    #[test]
    fn strings_and_comments_suppress_completions() {
        assert!(labels("SELECT 'SEL", 11).is_empty());
        assert!(labels("SELECT 1 -- SEL", 13).is_empty());
        assert!(labels("SELECT 1 /* SEL", 13).is_empty());
    }

    #[test]
    fn quotes_identifiers_with_spaces() {
        let labels = labels("SELECT * FROM Пр", 16);
        assert!(labels.contains(&r#""Продажи 2026""#.into()));
    }

    #[test]
    fn order_by_suggests_order_keywords() {
        let labels = labels("SELECT * FROM ds_basic ORDER BY ", 32);
        assert!(labels.contains(&"ASC".into()));
        assert!(labels.contains(&"DESC".into()));
    }

    #[test]
    fn cte_names_are_offered_as_tables() {
        let labels = labels("WITH recent AS (SELECT 1) SELECT * FROM re", 42);
        assert!(labels.contains(&"recent".into()));
    }

    #[test]
    fn replacement_covers_only_the_typed_prefix() {
        let typed = suggestions("SELECT na", 9);
        let name = typed.iter().find(|item| item.insert == "name").unwrap();
        assert_eq!(name.replace, 7..9);

        // After a dot the dot itself must survive: the edit range is empty.
        let qualified = "SELECT b. FROM ds_basic AS b";
        let dot = qualified.find("b.").unwrap() + 2;
        let after_dot = suggestions(qualified, dot);
        let name = after_dot.iter().find(|item| item.insert == "name").unwrap();
        assert_eq!(name.replace, dot..dot);
    }

    #[test]
    fn clause_keywords_work_after_a_column() {
        let labels = labels("SELECT amount FR", 16);
        assert!(labels.contains(&"FROM".into()));
    }

    #[test]
    fn order_and_filter_tails_keep_their_keywords() {
        assert!(labels("SELECT * FROM ds_basic ORDER BY name DE", 39).contains(&"DESC".into()));
        assert!(labels("SELECT * FROM ds_basic ORDER BY name DESC, ", 43).contains(&"ASC".into()));
        assert!(labels("SELECT * FROM ds_basic WHERE id = 1 AN", 38).contains(&"AND".into()));
    }
}
