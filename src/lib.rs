mod bridge;
mod config;
mod http;
mod lua;
mod mcp;
#[cfg(feature = "client")]
mod os_guard;

use gmod::lua::State;

#[gmod::gmod13_open]
fn gmod13_open(lua: State) -> i32 {
    let config = match unsafe { config::load(lua) } {
        Ok(config) => config,
        Err(error) => {
            unsafe { print(lua, &format!("[gmod-mcp] error de configuración: {error}")) };
            return 0;
        }
    };
    if !config.enabled {
        unsafe { print(lua, &format!("[gmod-mcp] desactivado: {}_enabled=0", config::PREFIX)) };
        return 0;
    }

    unsafe {
        #[cfg(not(feature = "client"))]
        keep_thinking(lua);
        install_think(lua);
        export_installer(lua);
    }

    match http::start(&config) {
        Ok(()) => unsafe {
            print(
                lua,
                &format!(
                    "[gmod-mcp] MCP en http://{}:{}/mcp",
                    config.bind, config.port
                ),
            );
            print(lua, &format!("[gmod-mcp] token: {}", config.token));
        },
        Err(error) => unsafe {
            print(lua, &format!("[gmod-mcp] error al iniciar: {error}"));
        },
    }
    0
}

/// The Think hook does not run on empty servers unless this is enabled.
#[cfg(not(feature = "client"))]
unsafe fn keep_thinking(lua: State) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("RunConsoleCommand"));
    if lua.is_function(-1) {
        lua.push_string("sv_hibernate_think");
        lua.push_string("1");
        lua.call(2, 0);
    }
    lua.set_top(top);
}

unsafe extern "C-unwind" fn install_hook(lua: State) -> i32 {
    install_think(lua);
    0
}

/// Exposed as gmod_mcp_install so the Lua loader can restore the hook after every map load.
unsafe fn export_installer(lua: State) {
    let top = lua.get_top();
    lua.push_globals();
    lua.push_string(if cfg!(feature = "client") { "gmod_mcp_client_install" } else { "gmod_mcp_install" });
    lua.push_function(install_hook);
    lua.set_table(-3);
    lua.set_top(top);
}

/// Runs on every Lua state teardown (map change / disconnect). The engine
/// may unload this DLL as soon as close returns, so every thread owned by
/// the module (HTTP server, OS-input guard) is stopped and joined here
/// before returning; `gmod13_open` starts them again on the next state.
#[gmod::gmod13_close]
fn gmod13_close(lua: State) -> i32 {
    unsafe { remove_think(lua) };
    lua::clear_refs();
    bridge::mark_removed();
    #[cfg(feature = "client")]
    os_guard::stop();
    http::stop();
    0
}

unsafe fn install_think(lua: State) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("hook"));
    if !lua.is_nil(-1) {
        lua.get_field(-1, gmod::lua_string!("Add"));
        lua.push_string("Think");
        lua.push_string("gmod_mcp");
        lua.push_function(bridge::pump);
        lua.call(3, 0);
        bridge::mark_installed();
    }
    lua.set_top(top);
}

unsafe fn remove_think(lua: State) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("hook"));
    if !lua.is_nil(-1) {
        lua.get_field(-1, gmod::lua_string!("Remove"));
        lua.push_string("Think");
        lua.push_string("gmod_mcp");
        lua.call(2, 0);
    }
    lua.set_top(top);
}

unsafe fn print(lua: State, message: &str) {
    let top = lua.get_top();
    lua.get_global(gmod::lua_string!("print"));
    lua.push_string(message);
    lua.call(1, 0);
    lua.set_top(top);
}
