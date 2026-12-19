use memora_storage::sensitive;

pub fn redact_text(value: &str) -> (String, bool) {
    if !sensitive(value) {
        return (value.to_string(), false);
    }
    let mut out = String::with_capacity(value.len());
    let mut redacted = false;
    for line in value.split_inclusive('\n') {
        if sensitive(line) {
            out.push_str("[redacted]\n");
            redacted = true;
        } else {
            out.push_str(line);
        }
    }
    if redacted && !value.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    (out, redacted)
}

pub fn redact_json(value: &serde_json::Value) -> (serde_json::Value, bool) {
    match value {
        serde_json::Value::String(text) => {
            let (text, redacted) = redact_text(text);
            (serde_json::Value::String(text), redacted)
        }
        serde_json::Value::Array(items) => {
            let mut redacted = false;
            let items = items
                .iter()
                .map(|item| {
                    let (item, hit) = redact_json(item);
                    redacted |= hit;
                    item
                })
                .collect();
            (serde_json::Value::Array(items), redacted)
        }
        serde_json::Value::Object(map) => {
            let mut redacted = false;
            let mut next = serde_json::Map::new();
            for (key, item) in map {
                if sensitive(key) {
                    next.insert(key.clone(), serde_json::Value::String("[redacted]".into()));
                    redacted = true;
                    continue;
                }
                let (item, hit) = redact_json(item);
                redacted |= hit;
                next.insert(key.clone(), item);
            }
            (serde_json::Value::Object(next), redacted)
        }
        other => (other.clone(), false),
    }
}
