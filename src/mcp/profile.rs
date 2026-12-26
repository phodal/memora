//! Profile changes are applied after indexing, preserving lexical scores.
use super::ToolProfile;
use rmcp::model::{CallToolResult, Tool};
use serde_json::Value;

impl ToolProfile {
    pub(super) fn describe(self, tool: &mut Tool) {
        if self == Self::Standard {
            return;
        }
        // Smaller local models often serialize optional arrays and flags as
        // strings. Only advertise the required input in the lean catalog.
        // All profiles still use the same strict request deserializer.
        if self == Self::Lean && tool.name == "memory.recall" {
            if let Some(fields) = std::sync::Arc::make_mut(&mut tool.input_schema)
                .get_mut("properties")
                .and_then(Value::as_object_mut)
            {
                fields.retain(|key, _| key == "task");
            }
            tool.description = Some(
                "Recall approved project decisions for a task. Empty results are inconclusive."
                    .into(),
            );
        }
        // Some validators reject schemars' Rust-specific unsigned format.
        // Preserve integer types, bounds and all other constraints.
        if let Some(fields) = std::sync::Arc::make_mut(&mut tool.input_schema)
            .get_mut("properties")
            .and_then(Value::as_object_mut)
        {
            for field in fields.values_mut() {
                if field["format"] == "uint"
                    && let Some(obj) = field.as_object_mut()
                {
                    obj.remove("format");
                }
            }
        }
        if self == Self::Guided
            && let Some(required) = tool.input_schema.get("required").and_then(Value::as_array)
            && !required.is_empty()
            && let Some(description) = &mut tool.description
        {
            let fields = required
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            description
                .to_mut()
                .push_str(&format!(" Required inputs include {fields}."));
        }
    }

    pub(super) fn render(self, name: &str, result: &mut CallToolResult) {
        if self == Self::Standard
            || result.is_error.unwrap_or(false)
            || !matches!(
                name,
                "memory.list"
                    | "memory.search"
                    | "knowledge.query"
                    | "checkpoint.list"
                    | "checkpoint.show"
                    | "handoff.list"
                    | "handoff.get"
                    | "session_handoff.list"
                    | "session_handoff.get"
            )
        {
            return;
        }
        let Some(rmcp::model::ContentBlock::Text(text)) = result.content.first_mut() else {
            return;
        };
        if let Ok(mut value) = serde_json::from_str::<Value>(&text.text) {
            let empty = value.as_array().is_some_and(Vec::is_empty);
            omit_absent(&mut value);
            text.text = value.to_string();
            if empty && self == Self::Guided {
                let hint = "No matches. Check the tool schema and try a different query.";
                result.content.push(rmcp::model::ContentBlock::text(hint));
            }
        }
    }
}

fn omit_absent(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, v| !v.is_null());
            fields.values_mut().for_each(omit_absent);
        }
        Value::Array(rows) => rows.iter_mut().for_each(omit_absent),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keep_array_positions_empty_lists_and_false_values() {
        let mut v = json!([null,{"missing":null,"count":0,"empty":[],"live":false,"row":{"id":"x","other":null}}]);
        omit_absent(&mut v);
        assert_eq!(
            v,
            json!([null,{"count":0,"empty":[],"live":false,"row":{"id":"x"}}])
        );
    }
}
