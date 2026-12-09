# gmod-mcp

MCP local para desarrollar y probar addons de Garry's Mod desde el servidor y el cliente.
Un módulo Rust atiende Streamable HTTP y ejecuta operaciones en el hilo Lua del juego; no usa RCON.

## Requisitos

- Servidor o cliente de Garry's Mod en la rama **x86-64** (`win64` o `linux64`).
- Rust nightly (el archivo `rust-toolchain.toml` lo selecciona automáticamente).
- Para compilar en Windows: Visual Studio Build Tools con el toolchain MSVC.

## Compilar

```powershell
.\build.ps1          # gmsv_gmod_mcp_win64.dll
.\build.ps1 -Client  # gmcl_gmod_mcp_win64.dll
.\build.ps1 -Linux   # gmsv_gmod_mcp_linux64.dll
.\build.ps1 -Linux -Client  # gmcl_gmod_mcp_linux64.dll
```

Los binarios quedan en `dist/`. Para Linux se necesita el target
`x86_64-unknown-linux-gnu` y compilar desde Linux/WSL.

## Instalar

Copiar los archivos correspondientes bajo `garrysmod/` del proceso respectivo:

| Servidor | Cliente local |
| --- | --- |
| `dist/gmsv_gmod_mcp_*64.dll` → `lua/bin/` | `dist/gmcl_gmod_mcp_*64.dll` → `lua/bin/` |
| `lua/autorun/server/gmod_mcp.lua` → `lua/autorun/server/` | `lua/autorun/client/gmod_mcp.lua` → `lua/autorun/client/` |
| | `lua/gmod_mcp/client.lua` → `lua/gmod_mcp/` |

El nombre del binario debe coincidir con el sistema (`win64` o `linux64`). Para
probar el cliente conectado a un servidor dedicado local, instala también
`lua/autorun/client/gmod_mcp.lua` y `lua/gmod_mcp/client.lua` en ese servidor:
Garry's Mod envía el autorun al conectarse y el servidor registra el helper
mediante `AddCSLuaFile`. El DLL `gmcl_` sigue instalándose solo en el juego.
Al activar el MCP, la consola de cada proceso muestra su URL y token al arrancar.

## Configuración

ConVars del servidor:

| ConVar | Default | Descripción |
| --- | --- | --- |
| `gmod_mcp_enabled` | `0` | Activación. |
| `gmod_mcp_bind` | `127.0.0.1` | Dirección de escucha. |
| `gmod_mcp_port` | `8765` | Puerto HTTP. |
| `gmod_mcp_token` | generado | Token Bearer obligatorio. |
| `gmod_mcp_hosts` | vacío | Hosts adicionales admitidos, separados por comas. |

El cliente usa `gmod_mcp_client_` como prefijo y el puerto **8766**. Ambos MCP
están desactivados por defecto: establece `gmod_mcp_enabled "1"` en el servidor
y/o `gmod_mcp_client_enabled "1"` en el cliente para activarlos. Las ConVars
archivadas conservan su valor anterior.

El token persiste en `garrysmod/data/gmod_mcp/server_token.txt` o
`client_token.txt`. Una ConVar con valor prevalece sobre el archivo. Si no se puede
guardar el token, el MCP no arranca. Las ConVars se leen al cargar el módulo; para
cambiarlas, reinicia el proceso. Un token fijo de servidor puede definirse en
`server.cfg` como `gmod_mcp_token "tu-token-fijo"`.

## Conectar un agente

Ejemplo para `opencode.json`:

```json
{
  "mcp": {
    "gmod-server": {
      "type": "remote",
      "enabled": false,
      "url": "http://127.0.0.1:8765/mcp",
      "headers": {
        "Authorization": "Bearer TU_TOKEN"
      }
    },
    "gmod-client": {
      "type": "remote",
      "enabled": false,
      "url": "http://127.0.0.1:8766/mcp",
      "headers": {
        "Authorization": "Bearer TOKEN_DEL_CLIENTE"
      }
    }
  }
}
```

Pon `enabled` en `true` para cada conexión que quieras usar.

Cualquier cliente MCP con Streamable HTTP y cabeceras personalizadas sirve.

## Herramientas

| Herramienta | Ámbito | Función |
| --- | --- | --- |
| `lua_inspect`, `lua_call`, `lua_eval`, `lua_release` | Ambos | Inspeccionar, llamar, ejecutar y liberar referencias Lua `$ref`. |
| `screenshot` | Cliente | Captura JPEG del fotograma (`PostRender`). |
| `ui_tree`, `ui_click`, `ui_type`, `ui_key` | Cliente | Inspección e interacción VGUI. |
| `os_mouse_move`, `os_mouse_click`, `os_mouse_drag`, `os_key`, `os_key_down`, `os_key_up`, `os_type`, `os_input_status` | Cliente | Entrada real del SO (enigo): mueven el cursor y el teclado físicos del usuario. Requieren la ventana del juego con foco; si no, la entrada cae en la ventana en primer plano. En Windows, el usuario puede bloquear toda la entrada `os_*` con Alt+F10 físico; un overlay siempre visible muestra el estado actual y el atajo, y Alt+F10 de nuevo desbloquea. |
| `player_input` | Cliente | Botones attack, attack2, use, reload, duck, jump, sprint y walk; duración máxima 10 s. |
| `movement_start`, `movement_stop`, `look` | Cliente | Movimiento y ángulo de vista. |
| `client_state` | Cliente | Mapa, salud, posición, arma y cursor. |

Las herramientas del cliente solo controlan el juego local; no otros clientes del servidor.

## Seguridad

- `lua_eval` y `lua_call` dan control total del proceso. El token debe mantenerse privado.
- Solo escucha en `127.0.0.1` por defecto. No expongas el puerto a Internet.
- Lua corre en el hilo del juego: el código bloqueante congela el proceso.

## Limitaciones

- Las capturas necesitan fotogramas renderizados; pueden fallar con el menú Escape abierto.
- Las peticiones Lua tienen un timeout de 30 s; `lua_call` admite hasta 16 argumentos.
- Las referencias `$ref` viven en el registro Lua del proceso (máximo 256).

## Desarrollo

```powershell
cargo test
cargo test --features client
```

La integración con Lua y las capturas requieren Garry's Mod en ejecución.
