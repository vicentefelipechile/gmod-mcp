use gmod::lua::State;

pub const DEFAULT_PORT: u16 = if cfg!(feature = "client") { 8766 } else { 8765 };
pub const PREFIX: &str = if cfg!(feature = "client") { "gmod_mcp_client" } else { "gmod_mcp" };
const TOKEN_FILE: &str = if cfg!(feature = "client") {
    "gmod_mcp/client_token.txt"
} else {
    "gmod_mcp/server_token.txt"
};
// GMod's Lua FCVAR enum: FCVAR_ARCHIVE is 128 (Source's 8192 is FCVAR_REPLICATED here).
const FCVAR_ARCHIVE: isize = 128;

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub token: String,
    pub allowed_hosts: Vec<String>,
}

/// Reads configuration from ConVars, creating them with defaults if missing.
/// Runs on the Lua thread during `gmod13_open`.
pub unsafe fn load(lua: State) -> Result<Config, String> {
    let enabled_name = format!("{PREFIX}_enabled");
    let bind_name = format!("{PREFIX}_bind");
    let port_name = format!("{PREFIX}_port");
    let token_name = format!("{PREFIX}_token");
    let hosts_name = format!("{PREFIX}_hosts");
    ensure_cvar(lua, &enabled_name, "0");
    ensure_cvar(lua, &bind_name, "127.0.0.1");
    ensure_cvar(lua, &port_name, &DEFAULT_PORT.to_string());
    ensure_cvar(lua, &token_name, "");
    ensure_cvar(lua, &hosts_name, "");

    let enabled = get_cvar_string(lua, &enabled_name)
        .map(|v| v.trim() != "0")
        .unwrap_or(false);
    let bind = get_cvar_string(lua, &bind_name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let port = get_cvar_string(lua, &port_name)
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|p| *p > 0)
        .unwrap_or(DEFAULT_PORT);

    let archived = get_cvar_string(lua, &token_name).unwrap_or_default();
    let saved = read_token(lua).unwrap_or_default();
    let token = choose_token(&archived, &saved);
    if token != saved {
        write_token(lua, &token)?;
    }
    if archived.trim().is_empty() {
        set_cvar_string(lua, &token_name, &token);
    }

    let mut allowed_hosts = vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
    if bind != "0.0.0.0" && bind != "::" && bind != "[::]" {
        allowed_hosts.push(bind.clone());
    }
    if let Some(extra) = get_cvar_string(lua, &hosts_name) {
        allowed_hosts.extend(
            extra
                .split(',')
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty()),
        );
    }
    allowed_hosts.sort();
    allowed_hosts.dedup();

    Ok(Config {
        enabled,
        bind,
        port,
        token,
        allowed_hosts,
    })
}

fn choose_token(archived: &str, saved: &str) -> String {
    if !archived.trim().is_empty() {
        archived.trim().to_string()
    } else if !saved.trim().is_empty() {
        saved.trim().to_string()
    } else {
        generate_token()
    }
}

unsafe fn read_token(lua: State) -> Option<String> {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("file"));
    lua.get_field(-1, gmod::lua_string!("Read"));
    lua.push_string(TOKEN_FILE);
    lua.push_string("DATA");
    lua.call(2, 1);
    let token = lua.get_string(-1).map(|value| value.into_owned());
    lua.set_top(top);
    token
}

unsafe fn write_token(lua: State, token: &str) -> Result<(), String> {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("file"));
    lua.get_field(-1, gmod::lua_string!("CreateDir"));
    lua.push_string("gmod_mcp");
    lua.call(1, 0);
    lua.get_field(-1, gmod::lua_string!("Write"));
    lua.push_string(TOKEN_FILE);
    lua.push_string(token);
    lua.call(2, 1);
    let written = lua.get_boolean(-1);
    lua.set_top(top);
    if written {
        Ok(())
    } else {
        Err(format!("could not persist MCP token to garrysmod/data/{TOKEN_FILE}"))
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 24];
    if getrandom::fill(&mut bytes).is_err() {
        // Fallback: not cryptographically strong, but the module still starts.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes[..16].copy_from_slice(&nanos.to_le_bytes());
        bytes[16..24].copy_from_slice(&(std::process::id() as u64).to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

unsafe fn ensure_cvar(lua: State, name: &str, default: &str) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("CreateConVar"));
    lua.push_string(name);
    lua.push_string(default);
    lua.push_integer(FCVAR_ARCHIVE);
    lua.push_string("gmod-mcp");
    lua.push_nil();
    lua.push_nil();
    lua.call(6, 0);
    lua.set_top(top);
}

unsafe fn get_cvar_string(lua: State, name: &str) -> Option<String> {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("GetConVar"));
    lua.push_string(name);
    lua.call(1, 1);
    let value = if lua.is_nil(-1) {
        None
    } else {
        lua.get_field(-1, gmod::lua_string!("GetString"));
        lua.push_value(-2);
        lua.call(1, 1);
        let v = lua.get_string(-1).map(|s| s.into_owned());
        v
    };
    lua.set_top(top);
    value
}

unsafe fn set_cvar_string(lua: State, name: &str, value: &str) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("GetConVar"));
    lua.push_string(name);
    lua.call(1, 1);
    if !lua.is_nil(-1) {
        lua.get_field(-1, gmod::lua_string!("SetString"));
        lua.push_value(-2);
        lua.push_string(value);
        lua.call(2, 0);
    }
    lua.set_top(top);
}

#[cfg(test)]
mod tests {
    #[test]
    fn generated_token_is_hex_and_long() {
        let token = super::generate_token();
        assert_eq!(token.len(), 48);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn realm_uses_separate_port_and_cvars() {
        if cfg!(feature = "client") {
            assert_eq!(super::DEFAULT_PORT, 8766);
            assert_eq!(super::PREFIX, "gmod_mcp_client");
        } else {
            assert_eq!(super::DEFAULT_PORT, 8765);
            assert_eq!(super::PREFIX, "gmod_mcp");
        }
    }

    #[test]
    fn token_prefers_explicit_cvar_then_saved_file() {
        assert_eq!(super::choose_token("manual", "saved"), "manual");
        assert_eq!(super::choose_token("", "saved"), "saved");
        assert_eq!(super::choose_token(" ", " saved\n"), "saved");
        assert_eq!(super::choose_token("", "").len(), 48);
    }
}
