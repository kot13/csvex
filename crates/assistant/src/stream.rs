use serde_json::{Map, Value};

use crate::tools::ToolSpec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedToolCall {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedOutput {
    pub text: String,
    pub tool_calls: Vec<ParsedToolCall>,
}

/// Splits a model response into prose and Qwen-style tool calls. Tool
/// argument values are coerced using the corresponding JSON schema.
pub fn parse_output(raw: &str, tools: &[ToolSpec]) -> ParsedOutput {
    let without_reasoning = strip_reasoning(raw);
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut rest = without_reasoning.as_str();
    let mut incomplete = false;
    while let Some(start) = rest.find("<tool_call>") {
        text.push_str(&rest[..start]);
        let after = &rest[start + "<tool_call>".len()..];
        let Some(end) = after.find("</tool_call>") else {
            incomplete = true;
            break;
        };
        let body = &after[..end];
        if let Some(call) = parse_tool_body(body, tools) {
            calls.push(call);
        }
        rest = &after[end + "</tool_call>".len()..];
    }
    if !incomplete {
        text.push_str(rest);
    }
    ParsedOutput {
        text: text.trim().to_string(),
        tool_calls: calls,
    }
}

fn strip_reasoning(raw: &str) -> String {
    let mut text = raw.to_string();
    while let Some(start) = text.find("<think>") {
        let Some(relative_end) = text[start..].find("</think>") else {
            // An unterminated reasoning block is not user-facing output.
            text.truncate(start);
            break;
        };
        let end = start + relative_end + "</think>".len();
        text.replace_range(start..end, "");
    }
    text.trim().to_string()
}

fn parse_tool_body(body: &str, tools: &[ToolSpec]) -> Option<ParsedToolCall> {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed).ok()?;
        let name = value
            .get("name")
            .or_else(|| value.get("function").and_then(|f| f.get("name")))
            .and_then(Value::as_str)?;
        let arguments = value
            .get("arguments")
            .or_else(|| value.get("function").and_then(|f| f.get("arguments")))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let arguments = match arguments {
            Value::String(text) => {
                serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text))
            }
            other => other,
        };
        let arguments = normalize_arguments(name, arguments, tools);
        return Some(ParsedToolCall {
            name: name.to_string(),
            arguments,
        });
    }
    let name_start = trimmed.find("<function=")?;
    let name_rest = &trimmed[name_start + "<function=".len()..];
    let name_end = name_rest.find('>')?;
    let name = name_rest[..name_end].trim();
    let after_name = &name_rest[name_end + 1..];
    let body_end = after_name.rfind("</function>").unwrap_or(after_name.len());
    let body = &after_name[..body_end];
    let mut arguments = Map::new();
    let mut rest = body;
    while let Some(start) = rest.find("<parameter=") {
        let after = &rest[start + "<parameter=".len()..];
        let Some(key_end) = after.find('>') else {
            break;
        };
        let key = after[..key_end].trim();
        let after_key = &after[key_end + 1..];
        let Some(value_end) = after_key.find("</parameter>") else {
            break;
        };
        let value = after_key[..value_end].trim_matches('\n');
        arguments.insert(key.to_string(), Value::String(value.to_string()));
        rest = &after_key[value_end + "</parameter>".len()..];
    }
    let arguments = normalize_arguments(name, Value::Object(arguments), tools);
    Some(ParsedToolCall {
        name: name.to_string(),
        arguments,
    })
}

fn normalize_arguments(name: &str, arguments: Value, tools: &[ToolSpec]) -> Value {
    let Some(schema) = tools
        .iter()
        .find(|tool| tool.name == name)
        .map(|tool| &tool.parameters)
    else {
        return arguments;
    };
    coerce_arguments(arguments, schema, schema, 0)
}

fn resolve<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let mut current = schema;
    for _ in 0..16 {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            return Some(current);
        };
        let name = reference.strip_prefix("#/$defs/")?;
        current = root.get("$defs")?.get(name)?;
    }
    None
}

const MAX_JSON_UNWRAP_DEPTH: usize = 8;

/// Coerces tool arguments according to the tool's JSON Schema. Some local
/// models wrap arrays and objects in JSON strings, sometimes more than once,
/// or stringify nested values. Those payloads are unwrapped so the tool
/// receives the structure its schema describes.
fn coerce_arguments(value: Value, schema: &Value, root: &Value, depth: usize) -> Value {
    if depth > 32 {
        return value;
    }
    let Some(schema) = resolve(root, schema) else {
        return value;
    };
    let Some(selected) = select_schema(root, schema, &value) else {
        return value;
    };
    let value = unwrap_json_string(value, selected, root);
    let Some(selected) = select_schema(root, selected, &value) else {
        return value;
    };
    match value {
        Value::Object(map) => {
            let properties = selected.get("properties").and_then(Value::as_object);
            let additional = selected
                .get("additionalProperties")
                .filter(|schema| schema.is_object());
            let coerced = map
                .into_iter()
                .map(|(key, value)| {
                    let property = properties
                        .and_then(|properties| properties.get(&key))
                        .or(additional);
                    let value = match property {
                        Some(property) => coerce_arguments(value, property, root, depth + 1),
                        None => value,
                    };
                    (key, value)
                })
                .collect();
            Value::Object(coerced)
        }
        Value::Array(items) => {
            let items = match selected.get("items") {
                Some(schema) => items
                    .into_iter()
                    .map(|item| coerce_arguments(item, schema, root, depth + 1))
                    .collect(),
                None => items,
            };
            Value::Array(items)
        }
        other => coerce_scalar(other, selected),
    }
}

/// Repeatedly unwraps JSON-encoded objects and arrays. A model may emit a
/// JSON string whose contents are another JSON string, so a single parse is
/// not enough. Only values the schema expects to be objects or arrays are
/// touched; ordinary strings stay as they are.
fn unwrap_json_string(value: Value, schema: &Value, root: &Value) -> Value {
    if !schema_allows(root, schema, "object") && !schema_allows(root, schema, "array") {
        return value;
    }
    let mut value = value;
    for _ in 0..MAX_JSON_UNWRAP_DEPTH {
        let Value::String(text) = &value else {
            break;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            break;
        }
        let parsed = serde_json::from_str::<Value>(trimmed)
            .ok()
            .or_else(|| parse_escaped_json(trimmed));
        match parsed {
            Some(Value::Object(_) | Value::Array(_)) => value = parsed.expect("parsed JSON"),
            Some(Value::String(inner)) => value = Value::String(inner),
            _ => break,
        }
    }
    value
}

/// Handles text such as `[{\"kind\":\"chart\"}]` where quotes inside a
/// would-be JSON array or object were escaped one extra time.
fn parse_escaped_json(text: &str) -> Option<Value> {
    if !text.contains("\\\"") {
        return None;
    }
    let quoted = format!("\"{}\"", text);
    let unescaped = serde_json::from_str::<String>(&quoted).ok()?;
    serde_json::from_str::<Value>(&unescaped).ok()
}

fn select_schema<'a>(root: &'a Value, schema: &'a Value, value: &Value) -> Option<&'a Value> {
    let schema = resolve(root, schema)?;
    for key in ["anyOf", "oneOf"] {
        let Some(branches) = schema.get(key).and_then(Value::as_array) else {
            continue;
        };
        if let Some(branch) = branches.iter().find(|branch| {
            resolve(root, branch)
                .map(|branch| value_matches(root, branch, value))
                .unwrap_or(false)
        }) {
            return resolve(root, branch);
        }
    }
    Some(schema)
}

fn value_matches(root: &Value, schema: &Value, value: &Value) -> bool {
    let Some(schema) = resolve(root, schema) else {
        return false;
    };
    for key in ["anyOf", "oneOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            return branches
                .iter()
                .any(|branch| value_matches(root, branch, value));
        }
    }
    match value {
        Value::Null => schema_allows_type(schema, "null"),
        Value::Bool(_) => schema_allows_type(schema, "boolean"),
        Value::Number(number) => {
            schema_allows_type(schema, "number")
                || schema_allows_type(schema, "integer") && (number.is_i64() || number.is_u64())
        }
        Value::String(text) => {
            schema_allows_type(schema, "string")
                || schema
                    .get("enum")
                    .and_then(Value::as_array)
                    .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(text)))
        }
        Value::Array(_) => schema_allows_type(schema, "array") || schema.get("items").is_some(),
        Value::Object(_) => {
            schema_allows_type(schema, "object")
                || schema.get("properties").is_some()
                || schema.get("additionalProperties").is_some()
        }
    }
}

fn schema_allows(root: &Value, schema: &Value, kind: &str) -> bool {
    let Some(schema) = resolve(root, schema) else {
        return false;
    };
    if schema_allows_type(schema, kind) {
        return true;
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array)
            && branches
                .iter()
                .any(|branch| schema_allows(root, branch, kind))
        {
            return true;
        }
    }
    match kind {
        "object" => schema.get("properties").is_some(),
        "array" => schema.get("items").is_some(),
        _ => false,
    }
}

fn schema_allows_type(schema: &Value, wanted: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(name)) => name == wanted,
        Some(Value::Array(names)) => names.iter().any(|name| name.as_str() == Some(wanted)),
        _ => false,
    }
}

fn coerce_scalar(value: Value, schema: &Value) -> Value {
    let type_name = schema.get("type").and_then(|kind| match kind {
        Value::String(name) => Some(name.as_str()),
        Value::Array(names) => names.iter().find_map(|name| {
            let name = name.as_str()?;
            (name != "null").then_some(name)
        }),
        _ => None,
    });
    match (value, type_name) {
        (Value::String(text), Some("boolean")) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(text),
        },
        (Value::String(text), Some("integer")) => {
            if let Ok(number) = text.trim().parse::<i64>() {
                Value::Number(number.into())
            } else {
                parse_json_or_string(text.trim())
            }
        }
        (Value::String(text), Some("number")) => {
            if let Ok(number) = text.trim().parse::<f64>()
                && let Some(number) = serde_json::Number::from_f64(number)
            {
                Value::Number(number)
            } else {
                parse_json_or_string(text.trim())
            }
        }
        (Value::String(text), Some("null")) if text.is_empty() || text == "null" => Value::Null,
        (Value::Number(number), Some("string")) => Value::String(number.to_string()),
        (Value::String(text), Some("object" | "array")) => parse_json_or_string(text.trim()),
        (Value::String(text), _) => {
            let trimmed = text.trim();
            if trimmed.starts_with('"') && trimmed.ends_with('"') {
                serde_json::from_str::<String>(trimmed)
                    .map(Value::String)
                    .unwrap_or(Value::String(text))
            } else {
                Value::String(text)
            }
        }
        (value, _) => value,
    }
}

fn parse_json_or_string(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string()))
}

/// Renders a tool call in the Qwen3.5 tool-call format for assistant history.
pub fn render_tool_call(name: &str, arguments: &Value) -> String {
    let mut rendered = format!("<tool_call>\n<function={name}>\n");
    if let Value::Object(map) = arguments {
        for (key, value) in map {
            let value = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            rendered.push_str(&format!("<parameter={key}>\n{value}\n</parameter>\n"));
        }
    }
    rendered.push_str("</function>\n</tool_call>");
    rendered
}

/// Renders a tool result as a Qwen3.5 tool-response user message.
pub fn render_tool_response(result: &Value) -> String {
    format!("<tool_response>\n{result}\n</tool_response>")
}

/// Hides reasoning and tool-call syntax while tokens stream to the UI.
#[derive(Debug, Default)]
pub struct StreamFilter {
    raw: String,
    emitted: String,
}

impl StreamFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> String {
        self.raw.push_str(chunk);
        let visible = visible_prefix(&self.raw);
        if visible.len() > self.emitted.len() && visible.starts_with(&self.emitted) {
            let delta = visible[self.emitted.len()..].to_string();
            self.emitted = visible;
            delta
        } else {
            String::new()
        }
    }

    pub fn finish(&mut self, tools: &[ToolSpec]) -> String {
        let final_text = parse_output(&self.raw, tools).text;
        if final_text.len() > self.emitted.len() && final_text.starts_with(&self.emitted) {
            let delta = final_text[self.emitted.len()..].to_string();
            self.emitted = final_text;
            delta
        } else {
            String::new()
        }
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }
}

fn visible_prefix(raw: &str) -> String {
    let mut text = raw;
    // Hide an opening reasoning block until it is closed.
    let trimmed = text.trim_start();
    if trimmed.starts_with("<think>") {
        if let Some(end) = trimmed.find("</think>") {
            text = &trimmed[end + "</think>".len()..];
            text = text.trim_start();
        } else {
            return String::new();
        }
    }
    if let Some(start) = text.find("<tool_call>") {
        text = &text[..start];
    } else {
        // Hold back a suffix that may become `<tool_call>` on the next token.
        const MARKER: &str = "<tool_call>";
        let max = MARKER.len().min(text.len());
        for hold in (1..=max).rev() {
            if text.is_char_boundary(text.len() - hold) && text.ends_with(&MARKER[..hold]) {
                text = &text[..text.len() - hold];
                break;
            }
        }
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "execute_sql".into(),
            description: "Run SQL".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sql": {"type": "string"},
                    "max_rows": {"type": ["integer", "null"]},
                    "include_stats": {"type": ["boolean", "null"]}
                },
                "required": ["sql"]
            }),
            read_only: false,
        }]
    }

    #[test]
    fn parses_qwen_tool_call_and_prose() {
        let raw = "I will check the rows first.\n<tool_call>\n<function=execute_sql>\n<parameter=sql>\nSELECT count(*) FROM ds_sales\n</parameter>\n<parameter=max_rows>\n100\n</parameter>\n</function>\n</tool_call>";
        let parsed = parse_output(raw, &tools());
        assert_eq!(parsed.text, "I will check the rows first.");
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].name, "execute_sql");
        assert_eq!(
            parsed.tool_calls[0].arguments["sql"],
            "SELECT count(*) FROM ds_sales"
        );
        assert_eq!(parsed.tool_calls[0].arguments["max_rows"], json!(100));
    }

    #[test]
    fn parses_json_tool_calls_and_boolean_arguments() {
        let raw = r#"<tool_call>{"name":"execute_sql","arguments":"{\"sql\":\"SELECT 1\",\"include_stats\":\"true\"}"}</tool_call>"#;
        let parsed = parse_output(raw, &tools());
        assert_eq!(parsed.text, "");
        assert_eq!(parsed.tool_calls[0].arguments["include_stats"], json!(true));
    }

    #[test]
    fn unwraps_stringified_widget_arguments_for_dashboard_tools() {
        let tools = crate::tools::all_tools();
        let widgets = r#"[{"kind":"chart","title":"Users per day","analytics":{"group_by":["Date"],"aggregates":[{"function":"count","alias":"User count"}],"source":{"search":""}}}]"#;
        // The model may emit the array as a JSON string, or even as a JSON
        // string that still contains another quoted JSON payload.
        let quoted = serde_json::to_string(widgets).expect("quoted widgets");
        let body = json!({
            "name": "create_dashboard",
            "arguments": {
                "dataset_id": "ds_1",
                "title": "Users",
                "widgets": quoted,
            }
        });
        let raw = format!("<tool_call>{body}</tool_call>");
        let parsed = parse_output(&raw, &tools);
        let call = &parsed.tool_calls[0];
        let widgets = &call.arguments["widgets"];
        assert!(widgets.is_array(), "{widgets}");
        assert_eq!(widgets[0]["analytics"]["group_by"], json!(["Date"]));
        assert_eq!(
            widgets[0]["analytics"]["aggregates"],
            json!([{"function": "count", "alias": "User count"}])
        );
        assert_eq!(widgets[0]["kind"], "chart");
    }

    #[test]
    fn unwraps_stringified_nested_objects_and_escaped_json() {
        let tools = crate::tools::all_tools();
        let widget = json!({
            "kind": "chart",
            "title": "Users",
            "analytics": {
                "group_by": "[\"Date\"]",
                "aggregates": "[{\"function\":\"count\",\"alias\":\"User count\"}]",
                "source": "{\"search\":\"\"}"
            }
        });
        let widgets = serde_json::to_string(&vec![widget]).expect("widgets");
        let quoted = serde_json::to_string(&widgets).expect("quoted widgets");
        let body = json!({
            "name": "create_dashboard",
            "arguments": {"dataset_id": "ds_1", "title": "Users", "widgets": quoted}
        });
        let raw = format!("<tool_call>{body}</tool_call>");
        let parsed = parse_output(&raw, &tools);
        let widget = &parsed.tool_calls[0].arguments["widgets"][0];
        assert_eq!(widget["analytics"]["group_by"], json!(["Date"]));
        assert_eq!(widget["analytics"]["aggregates"][0]["function"], "count");
        assert_eq!(widget["analytics"]["source"]["search"], "");

        let escaped = r#"<tool_call>
<function=create_dashboard>
<parameter=dataset_id>
ds_1
</parameter>
<parameter=title>
Users
</parameter>
<parameter=widgets>
[{\"kind\":\"chart\",\"title\":\"Users\"}]
</parameter>
</function>
</tool_call>"#;
        let parsed = parse_output(escaped, &tools);
        assert_eq!(
            parsed.tool_calls[0].arguments["widgets"][0]["kind"],
            "chart"
        );
    }

    #[test]
    fn strips_reasoning_and_multiple_calls() {
        let raw = "<think>private reasoning</think>\n<tool_call>\n<function=execute_sql>\n<parameter=sql>\nSELECT 1\n</parameter>\n</function>\n</tool_call>\n<tool_call>\n<function=execute_sql>\n<parameter=sql>\nSELECT 2\n</parameter>\n</function>\n</tool_call>";
        let parsed = parse_output(raw, &tools());
        assert_eq!(parsed.text, "");
        assert_eq!(parsed.tool_calls.len(), 2);
    }

    #[test]
    fn stream_filter_hides_tool_call_and_holds_split_marker() {
        let tools = tools();
        let mut filter = StreamFilter::new();
        let mut visible = String::new();
        for chunk in [
            "Hello <",
            "world",
            ">\n<tool",
            "_call>\n<function=execute_sql>",
        ] {
            visible.push_str(&filter.push(chunk));
        }
        visible.push_str(&filter.finish(&tools));
        assert_eq!(visible, "Hello <world>\n");
        assert!(filter.raw().contains("<function=execute_sql>"));
    }

    #[test]
    fn stream_filter_hides_reasoning() {
        let mut filter = StreamFilter::new();
        assert_eq!(filter.push("<think>secret"), "");
        assert_eq!(filter.push("</think>\nAnswer"), "Answer");
        assert_eq!(filter.finish(&[]), "");
    }

    #[test]
    fn renders_tool_call_and_response() {
        let call = render_tool_call("execute_sql", &json!({"sql": "SELECT 1", "max_rows": 10}));
        assert!(call.contains("<function=execute_sql>"));
        assert!(call.contains("<parameter=sql>\nSELECT 1\n</parameter>"));
        assert!(call.contains("<parameter=max_rows>\n10\n</parameter>"));
        let response = render_tool_response(&json!({"rows": 1}));
        assert_eq!(response, "<tool_response>\n{\"rows\":1}\n</tool_response>");
    }
}
