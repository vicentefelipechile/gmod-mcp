use gmod::lua::{State, LUA_MULTRET};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::ffi::CString;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const MAX_REFS: usize = 256;
const MAX_STRING_CHARS: usize = 16_000;

pub enum Request {
    Eval {
        code: String,
    },
    Call {
        path: String,
        args: Vec<Value>,
        max_results: usize,
    },
    Inspect {
        path: String,
        depth: u32,
        max_items: usize,
        filter: Option<String>,
    },
    Release {
        reference: String,
    },
}

pub struct Encoder {
    depth: u32,
    max_items: usize,
    filter: Option<String>,
    budget: usize,
}

impl Encoder {
    pub fn new(depth: u32, max_items: usize, filter: Option<String>) -> Self {
        Self {
            depth: depth.min(3),
            max_items: max_items.clamp(1, 1000),
            filter,
            budget: 4096,
        }
    }
}

/// Executes a request on the Lua thread. The caller must restore the stack.
pub unsafe fn execute(lua: State, request: Request) -> Result<Value, String> {
    let top = lua.get_top();
    let result = match request {
        Request::Eval { code } => eval(lua, &code),
        Request::Call {
            path,
            args,
            max_results,
        } => call(lua, &path, &args, max_results.clamp(1, 64)),
        Request::Inspect {
            path,
            depth,
            max_items,
            filter,
        } => inspect(lua, &path, depth, max_items, filter),
        Request::Release { reference } => release(lua, &reference),
    };
    lua.set_top(top);
    result
}

unsafe fn eval(lua: State, code: &str) -> Result<Value, String> {
    let top = lua.get_top();
    let name = CString::new("gmod-mcp").map_err(|_| "nombre de chunk inválido")?;
    lua.load_buffer(code.as_bytes(), name.as_ptr())
        .map_err(|e| format!("error de compilación: {e:?}"))?;

    if lua.pcall(0, LUA_MULTRET, 0) != 0 {
        return Err(take_error(lua));
    }

    let count = lua.get_top() - top;
    let mut encoder = Encoder::new(3, 100, None);
    let depth = encoder.depth;
    let mut results = Vec::with_capacity((count as usize).min(64));
    for i in 0..count {
        results.push(encode(lua, top + i + 1, &mut encoder, depth, &mut Vec::new()));
    }
    Ok(json!({ "results": results }))
}

unsafe fn call(
    lua: State,
    path: &str,
    args: &[Value],
    max_results: usize,
) -> Result<Value, String> {
    let base = lua.get_top();
    if args.len() > 16 {
        return Err("demasiados argumentos (máximo 16)".to_string());
    }
    resolve(lua, path)?;
    if !lua.is_function(-1) {
        return Err(format!(
            "'{path}' no es una función (es {})",
            lua.get_type(-1)
        ));
    }

    for arg in args {
        push_json(lua, arg, 4)?;
    }

    let nargs = args.len() as i32;
    if lua.pcall(nargs, LUA_MULTRET, 0) != 0 {
        return Err(take_error(lua));
    }

    let count = lua.get_top() - base;
    let take = (count.max(0) as usize).min(max_results);
    let mut encoder = Encoder::new(3, 100, None);
    let depth = encoder.depth;
    let mut results = Vec::with_capacity(take);
    for i in 0..take {
        results.push(encode(lua, base + i as i32 + 1, &mut encoder, depth, &mut Vec::new()));
    }
    Ok(json!({ "results": results, "returned": count }))
}

unsafe fn inspect(
    lua: State,
    path: &str,
    depth: u32,
    max_items: usize,
    filter: Option<String>,
) -> Result<Value, String> {
    let path = path.trim();
    if path.is_empty() {
        lua.push_globals();
    } else {
        resolve(lua, path)?;
    }
    let mut encoder = Encoder::new(depth, max_items, filter);
    let encode_depth = encoder.depth;
    Ok(encode(lua, -1, &mut encoder, encode_depth, &mut Vec::new()))
}

unsafe fn release(lua: State, reference: &str) -> Result<Value, String> {
    let mut store = refs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = store.by_id.remove(reference) {
        store.by_ptr.remove(&entry.pointer);
        if entry.generation != crate::bridge::generation() {
            return Err(stale(entry.generation));
        }
        lua.dereference(entry.reference);
        Ok(json!({ "released": reference }))
    } else {
        Err(format!("referencia desconocida: {reference}"))
    }
}

unsafe fn resolve(lua: State, path: &str) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("ruta vacía".to_string());
    }
    let mut segments = path.split('.');
    let first = segments.next().unwrap_or_default();
    if first.is_empty() {
        return Err("ruta inválida".to_string());
    }

    if let Some(id) = first.strip_prefix("$ref:") {
        push_ref(lua, id)?;
    } else {
        let key = CString::new(first).map_err(|_| "nombre inválido")?;
        lua.push_globals();
        lua.get_field(-1, key.as_ptr());
        lua.remove(-2);
    }

    for segment in segments {
        if segment.is_empty() {
            return Err("ruta inválida".to_string());
        }
        if let Ok(index) = segment.parse::<isize>() {
            lua.push_integer(index);
            lua.get_table(-2);
            lua.remove(-2);
        } else {
            let key = CString::new(segment).map_err(|_| "nombre inválido")?;
            lua.get_field(-1, key.as_ptr());
            lua.remove(-2);
        }
    }
    Ok(())
}

unsafe fn take_error(lua: State) -> String {
    let message = lua
        .get_string(-1)
        .map(|s| s.into_owned())
        .unwrap_or_else(|| "error Lua desconocido".to_string());
    lua.pop();
    message
}

enum Key {
    Int(i64),
    Str(String),
}

unsafe fn encode(
    lua: State,
    index: i32,
    encoder: &mut Encoder,
    depth: u32,
    visited: &mut Vec<usize>,
) -> Value {
    if encoder.budget == 0 {
        return json!({ "$truncated": true });
    }
    encoder.budget -= 1;
    lua.push_value(index);
    let absolute = lua.get_top();
    let value = encode_top(lua, absolute, encoder, depth, visited);
    lua.pop();
    value
}

unsafe fn encode_top(
    lua: State,
    index: i32,
    encoder: &mut Encoder,
    depth: u32,
    visited: &mut Vec<usize>,
) -> Value {
    match lua.get_type(index) {
        "nil" => Value::Null,
        "boolean" => Value::Bool(lua.get_boolean(index)),
        "number" => number_json(lua.to_number(index)),
        "string" => {
            let text = lua
                .get_string(index)
                .map(|s| s.into_owned())
                .unwrap_or_default();
            Value::String(truncate(text))
        }
        "table" => {
            let pointer = lua.to_pointer(index) as usize;
            if depth == 0 || (pointer != 0 && visited.contains(&pointer)) {
                return make_ref(lua, index, "table");
            }
            visited.push(pointer);
            let value = encode_table(lua, index, encoder, depth, visited);
            visited.pop();
            value
        }
        other => make_ref(lua, index, other),
    }
}

unsafe fn encode_table(
    lua: State,
    index: i32,
    encoder: &mut Encoder,
    depth: u32,
    visited: &mut Vec<usize>,
) -> Value {
    lua.push_value(index);
    let table = lua.get_top();
    lua.push_nil();

    let mut ints: Vec<(i64, Value)> = Vec::new();
    let mut strings: Vec<(String, Value)> = Vec::new();
    let mut skipped = false;
    let mut truncated = false;

    while lua.next(table) != 0 {
        // key at -2, value at -1
        let key = key_of(lua, -2);
        let include = match &key {
            Some(Key::Str(name)) => encoder
                .filter
                .as_ref()
                .is_none_or(|f| name.to_lowercase().contains(&f.to_lowercase())),
            Some(Key::Int(_)) => encoder.filter.is_none(),
            None => {
                skipped = true;
                false
            }
        };

        if include {
            if ints.len() + strings.len() < encoder.max_items {
                let value = encode(lua, -1, encoder, depth.saturating_sub(1), visited);
                match key.unwrap() {
                    Key::Int(number) => ints.push((number, value)),
                    Key::Str(name) => strings.push((name, value)),
                }
            } else {
                truncated = true;
            }
        }

        lua.pop(); // pop value, keep key for next()
    }
    lua.pop(); // pop table duplicate

    ints.sort_by_key(|(key, _)| *key);
    strings.sort_by(|(a, _), (b, _)| a.cmp(b));

    let sequential = ints
        .iter()
        .enumerate()
        .all(|(i, (key, _))| *key == i as i64 + 1);

    if sequential && strings.is_empty() && !truncated {
        return Value::Array(ints.into_iter().map(|(_, value)| value).collect());
    }

    let mut map = Map::new();
    for (key, value) in ints {
        map.insert(key.to_string(), value);
    }
    for (key, value) in strings {
        map.insert(key, value);
    }
    if truncated {
        map.insert("$truncated".to_string(), Value::Bool(true));
        map.insert(
            "$ref".to_string(),
            make_ref(lua, index, "table").get("$ref").cloned().unwrap_or(Value::Null),
        );
    }
    if skipped {
        map.insert("$skipped_keys".to_string(), Value::Bool(true));
    }
    Value::Object(map)
}

unsafe fn key_of(lua: State, index: i32) -> Option<Key> {
    match lua.get_type(index) {
        "string" => {
            lua.push_value(index);
            let key = lua.get_string(-1).map(|s| Key::Str(s.into_owned()));
            lua.pop();
            Some(key?)
        }
        "number" => {
            let number = lua.to_number(index);
            if number.is_finite()
                && number.fract() == 0.0
                && number >= i64::MIN as f64
                && number <= i64::MAX as f64
            {
                Some(Key::Int(number as i64))
            } else {
                Some(Key::Str(truncate(number.to_string())))
            }
        }
        _ => None,
    }
}

fn number_json(number: f64) -> Value {
    if number.is_finite() {
        serde_json::Number::from_f64(number)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(number.to_string()))
    } else {
        Value::String(number.to_string())
    }
}

fn truncate(text: String) -> String {
    if text.chars().count() <= MAX_STRING_CHARS {
        return text;
    }
    let cut: String = text.chars().take(MAX_STRING_CHARS).collect();
    format!("{cut}… (truncado)")
}

unsafe fn push_json(lua: State, value: &Value, depth: u32) -> Result<(), String> {
    if depth == 0 {
        return Err("JSON anidado demasiado profundo (máximo 4)".to_string());
    }
    match value {
        Value::Null => lua.push_nil(),
        Value::Bool(boolean) => lua.push_boolean(*boolean),
        Value::Number(number) => lua.push_number(
            number
                .as_f64()
                .ok_or_else(|| "número JSON fuera de rango".to_string())?,
        ),
        Value::String(text) => lua.push_string(text),
        Value::Array(items) => {
            lua.create_table(items.len() as i32, 0);
            for (i, item) in items.iter().enumerate() {
                lua.push_integer(i as isize + 1);
                push_json(lua, item, depth - 1)?;
                lua.set_table(-3);
            }
        }
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                push_ref(lua, reference)?;
            } else {
                lua.create_table(0, map.len() as i32);
                for (key, item) in map {
                    lua.push_string(key);
                    push_json(lua, item, depth - 1)?;
                    lua.set_table(-3);
                }
            }
        }
    }
    Ok(())
}

// --- registry references -------------------------------------------------

struct RefEntry {
    reference: gmod::lua::LuaReference,
    pointer: usize,
    used: Instant,
    generation: u64,
}

#[derive(Default)]
struct RefStore {
    next: u64,
    by_id: HashMap<String, RefEntry>,
    by_ptr: HashMap<usize, String>,
}

static REFS: OnceLock<Mutex<RefStore>> = OnceLock::new();

fn refs() -> &'static Mutex<RefStore> {
    REFS.get_or_init(|| Mutex::new(RefStore::default()))
}

/// Drops every reference without dereferencing: registry IDs belong to the Lua
/// state being torn down and mean nothing (or collide) in the next one.
pub fn clear_refs() {
    let mut store = refs().lock().unwrap_or_else(|e| e.into_inner());
    store.by_id.clear();
    store.by_ptr.clear();
}

fn stale(reference_generation: u64) -> String {
    format!(
        "referencia obsoleta de un mapa anterior (generación {reference_generation}); inspecciona el valor otra vez"
    )
}

unsafe fn make_ref(lua: State, index: i32, type_name: &str) -> Value {
    let pointer = lua.to_pointer(index) as usize;
    let mut store = refs().lock().unwrap_or_else(|e| e.into_inner());

    if pointer != 0 {
        if let Some(id) = store.by_ptr.get(&pointer).cloned() {
            let is_stale = store
                .by_id
                .get(&id)
                .is_none_or(|entry| entry.generation != crate::bridge::generation());
            if is_stale {
                // Same heap address, previous Lua state: not the same object.
                store.by_id.remove(&id);
                store.by_ptr.remove(&pointer);
            } else {
                if let Some(entry) = store.by_id.get_mut(&id) {
                    entry.used = Instant::now();
                }
                return json!({ "$ref": id, "$type": type_name });
            }
        }
    }

    if store.by_id.len() >= MAX_REFS {
        if let Some(oldest) = store
            .by_id
            .iter()
            .min_by_key(|(_, entry)| entry.used)
            .map(|(id, _)| id.clone())
        {
            if let Some(entry) = store.by_id.remove(&oldest) {
                store.by_ptr.remove(&entry.pointer);
                if entry.generation == crate::bridge::generation() {
                    lua.dereference(entry.reference);
                }
            }
        }
    }

    lua.push_value(index);
    let reference = lua.reference();
    let id = format!("r{}", store.next);
    store.next += 1;
    store.by_id.insert(
        id.clone(),
        RefEntry {
            reference,
            pointer,
            used: Instant::now(),
            generation: crate::bridge::generation(),
        },
    );
    if pointer != 0 {
        store.by_ptr.insert(pointer, id.clone());
    }
    json!({ "$ref": id, "$type": type_name })
}

unsafe fn push_ref(lua: State, id: &str) -> Result<(), String> {
    let mut store = refs().lock().unwrap_or_else(|e| e.into_inner());
    let entry = store
        .by_id
        .get_mut(id)
        .ok_or_else(|| format!("referencia desconocida: {id}"))?;
    if entry.generation != crate::bridge::generation() {
        return Err(stale(entry.generation));
    }
    entry.used = Instant::now();
    lua.from_reference(entry.reference);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn truncate_keeps_short_strings() {
        assert_eq!(super::truncate("hola".into()), "hola");
    }

    #[test]
    fn truncate_cuts_long_strings() {
        let long = "x".repeat(super::MAX_STRING_CHARS + 10);
        let short = super::truncate(long);
        assert!(short.ends_with("(truncado)"));
        assert_eq!(short.chars().count(), super::MAX_STRING_CHARS + "… (truncado)".chars().count());
    }

    #[test]
    fn clear_refs_drops_every_entry() {
        {
            let mut store = super::refs().lock().unwrap();
            store.by_id.insert(
                "r-test".into(),
                super::RefEntry {
                    reference: 1,
                    pointer: 0,
                    used: std::time::Instant::now(),
                    generation: 0,
                },
            );
            store.by_ptr.insert(1, "r-test".into());
        }
        super::clear_refs();
        let store = super::refs().lock().unwrap();
        assert!(store.by_id.is_empty() && store.by_ptr.is_empty());
    }

    #[test]
    fn numbers_survive_roundtrip() {
        assert_eq!(super::number_json(3.5), serde_json::json!(3.5));
        assert_eq!(super::number_json(f64::NAN), serde_json::json!("NaN"));
    }
}
