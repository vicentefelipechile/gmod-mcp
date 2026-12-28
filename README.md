# gmod-mcp

MCP local para desarrollar y probar addons de Garry's Mod desde el servidor y el cliente.
Un módulo Rust atiende Streamable HTTP y ejecuta operaciones en el hilo Lua del juego; no usa RCON.
Además, un proceso externo (`gmod-mcp-host`, por stdio) vive **fuera** del juego en la
máquina del servidor: funciona con GMod apagado y controla su ciclo de vida. Es la
pieza de host; no necesita cliente (sin ventana, capturas ni entrada de SO).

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
.\build.ps1 -HostProcess         # gmod_mcp_host_win64.exe (MCP externo)
.\build.ps1 -Linux -HostProcess  # gmod_mcp_host_linux64 (MCP externo)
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

Variables del proceso externo (`gmod-mcp-host`, vía `environment` en OpenCode):

| Variable | Default | Descripción |
| --- | --- | --- |
| `GMOD_HOST_START_CMD` | — | Comando de arranque configurado (obligatorio para `host_start`). |
| `GMOD_HOST_STOP_CMD` | — | Comando de parada configurado; si falta, se usa SIGTERM/SIGKILL. |
| `GMOD_HOST_WORKDIR` | cwd del MCP | Directorio de trabajo del comando de arranque. |
| `GMOD_HOST_LOG_FILE` | — | Log de consola: salida del arranque y origen de `host_logs`. |
| `GMOD_HOST_PROCESS_MATCH` | `srcds` | Nombre/comando de proceso a buscar en el SO. |
| `GMOD_HOST_PORT` | `27015` | Puerto del servidor que se reporta como ocupado/libre. |
| `GMOD_HOST_START_TIMEOUT` | `30` | Segundos de espera tras arrancar. |
| `GMOD_HOST_STOP_TIMEOUT` | `15` | Segundos de gracia antes de SIGKILL. |

Ninguna herramienta acepta comandos por argumento: arranque y parada usan solo
lo configurado aquí. `host_config` tampoco vuelca los comandos (pueden llevar
secretos como `+sv_setsteamaccount`), solo indica si están definidos.

## Conectar un agente

Ejemplo para `opencode.json` (V2) con el servidor dedicado —interno y externo—.
No hace falta cliente en este caso: todo vive en la máquina del servidor.

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "gmod-host": {
        "type": "local",
        "command": ["/ruta/gmod_mcp_host_linux64"],
        "protocol": "legacy",
        "cwd": "/ruta/al/servidor",
        "environment": {
          "GMOD_HOST_START_CMD": "./srcds_run_x64 -console -game garrysmod -port 27015 +map rp_example +gamemode liferp",
          "GMOD_HOST_WORKDIR": "/ruta/al/servidor",
          "GMOD_HOST_LOG_FILE": "/ruta/al/servidor/console.log",
          "GMOD_HOST_PROCESS_MATCH": "srcds",
          "GMOD_HOST_PORT": "27015"
        }
      },
      "gmod-server": {
        "type": "remote",
        "url": "http://127.0.0.1:8765/mcp",
        "oauth": false,
        "disabled": true,
        "headers": {
          "Authorization": "Bearer {env:GMOD_MCP_TOKEN}"
        }
      }
    }
  }
}
```

Quita `"disabled": true` del MCP interno cuando quieras usarlo (solo responde
con el servidor arrancado). El flujo esperado es: `gmod-host` arranca o revisa
el servidor apagado; una vez en marcha, `gmod-server` inspecciona el Lua vivo.
Si además tienes un cliente local, el MCP de cliente es el mismo patrón remoto
contra `http://127.0.0.1:8766/mcp`.

Cualquier cliente MCP con Streamable HTTP y cabeceras personalizadas sirve,
y cualquier cliente stdio sirve para el host externo.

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

Herramientas del proceso externo (`gmod-mcp-host`, stdio, sin GMod en marcha):

| Herramienta | Ámbito | Función |
| --- | --- | --- |
| `host_status` | Host | ¿El proceso del servidor corre? PIDs, actividad, CPU/RAM (Linux) y puerto. |
| `host_start` | Host | Arranca con `GMOD_HOST_START_CMD`; no duplica si ya corre. |
| `host_stop` | Host | Para con `GMOD_HOST_STOP_CMD` o SIGTERM/SIGKILL (wrappers incluidos). |
| `host_restart` | Host | Parada completa + arranque. |
| `host_logs` | Host | Últimas líneas del log configurado o de `path`. |
| `host_config` | Host | Configuración efectiva con comandos redactados. |

## Seguridad

- `lua_eval` y `lua_call` dan control total del proceso. El token debe mantenerse privado.
- Solo escucha en `127.0.0.1` por defecto. No expongas el puerto a Internet.
- Lua corre en el hilo del juego: el código bloqueante congela el proceso.
- El host externo no escucha en red: es stdio local. Sus herramientas de ciclo
  de vida usan solo los comandos configurados por entorno, nunca texto libre
  del agente, y no se aceptan rutas de arranque por argumento.

## Limitaciones

- Las capturas necesitan fotogramas renderizados; pueden fallar con el menú Escape abierto.
- Las peticiones Lua tienen un timeout de 30 s; `lua_call` admite hasta 16 argumentos.
- Las referencias `$ref` viven en el registro Lua del proceso (máximo 256).

## Desarrollo

```powershell
cargo test
cargo test --features client
cargo test --bin gmod_mcp_host
```

La integración con Lua y las capturas requieren Garry's Mod en ejecución.
