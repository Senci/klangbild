//! Reads settings field by field, so that one bad value never discards the rest.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

/// A settings type whose value ranges can be checked.
///
/// `check` must accept the default value and any subset of a valid list.
pub trait Checked: Serialize + DeserializeOwned + Default {
    fn check(&self) -> bool;
}

/// Overlays `input` on the defaults. Every value that does not parse or is out of range keeps its
/// default and is named in `issues`.
pub fn read<T: Checked>(input: &Value, issues: &mut Vec<String>) -> T {
    let defaults = serde_json::to_value(T::default()).expect("settings serialize to JSON");

    let mut whole = defaults.clone();
    merge(&mut whole, input);
    if let Some(value) = parse(&whole) {
        return value;
    }

    let mut root = defaults;
    let mut left = Vec::new();
    overlay::<T>(&mut root, "", input, &mut left);
    // Limits belong together: one can be out of range only because the other one still has its
    // default. So what was left out is tried again as long as that helps.
    while !left.is_empty() {
        let mut still = Vec::new();
        overlay::<T>(&mut root, "", input, &mut still);
        let helped = still.len() < left.len();
        left = still;
        if !helped {
            break;
        }
    }
    issues.append(&mut left);
    parse(&root).unwrap_or_default()
}

fn parse<T: Checked>(value: &Value) -> Option<T> {
    T::deserialize(value).ok().filter(T::check)
}

fn merge(base: &mut Value, input: &Value) {
    match (base, input) {
        (Value::Object(base), Value::Object(input)) => {
            for (key, value) in input {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (base, input) => *base = input.clone(),
    }
}

fn overlay<T: Checked>(root: &mut Value, at: &str, input: &Value, issues: &mut Vec<String>) {
    match (root.pointer_mut(at), input) {
        (Some(Value::Object(base)), Value::Object(fields)) => {
            let known: Vec<_> = fields
                .iter()
                .map(|(key, value)| (key, value, base.contains_key(key)))
                .collect();
            for (key, value, exists) in known {
                let child = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                if exists {
                    overlay::<T>(root, &child, value, issues);
                } else {
                    try_insert::<T>(root, at, key, value, issues);
                }
            }
        }
        (Some(list @ Value::Array(_)), Value::Array(items)) => {
            *list = Value::Array(Vec::new());
            for (index, item) in items.iter().enumerate() {
                array(root, at).push(item.clone());
                if parse::<T>(root).is_none() {
                    array(root, at).pop();
                    issues.push(format!("{}[{index}]", name(at)));
                }
            }
        }
        (Some(slot), _) => {
            let previous = std::mem::replace(slot, input.clone());
            if parse::<T>(root).is_none() {
                *root.pointer_mut(at).expect("the slot exists") = previous;
                issues.push(name(at));
            }
        }
        (None, _) => unreachable!("only existing paths are visited"),
    }
}

/// Map entries have no default, so they are added one at a time.
fn try_insert<T: Checked>(
    root: &mut Value,
    at: &str,
    key: &str,
    value: &Value,
    issues: &mut Vec<String>,
) {
    let object = |root: &mut Value, value: Option<&Value>| {
        let map = root.pointer_mut(at).and_then(Value::as_object_mut);
        let map = map.expect("the parent is an object");
        match value {
            Some(value) => map.insert(key.to_owned(), value.clone()),
            None => map.remove(key),
        };
    };
    object(root, Some(value));
    if parse::<T>(root).is_none() {
        object(root, None);
        issues.push(name(&format!("{at}/{key}")));
    }
}

fn array<'a>(root: &'a mut Value, at: &str) -> &'a mut Vec<Value> {
    root.pointer_mut(at)
        .and_then(Value::as_array_mut)
        .expect("the slot is a list")
}

fn name(pointer: &str) -> String {
    match pointer.trim_start_matches('/') {
        "" => "the whole value".to_owned(),
        path => path.replace('/', "."),
    }
}
