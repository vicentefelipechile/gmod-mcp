use crate::bridge::submit;
use crate::lua::Request;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};
use serde::Deserialize;
#[cfg(feature = "client")]
use serde_json::{json, Value};
#[cfg(feature = "client")]
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct GmodMcp {
    tool_router: ToolRouter<Self>,
}

impl GmodMcp {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EvalParams {
    #[schemars(description = "Código Lua 5.1/LuaJIT. Se devuelven todos los valores de retorno.")]
    pub code: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CallParams {
    #[schemars(
        description = "Ruta con puntos, por ejemplo \"game.GetMap\" o \"$ref:r2.Kick\". Los segmentos numéricos acceden a índices de tabla."
    )]
    pub path: String,
    #[serde(default)]
    #[schemars(description = "Argumentos en JSON. Un objeto {\"$ref\":\"r1\"} pasa el valor referenciado.")]
    pub args: Vec<serde_json::Value>,
    #[serde(default = "default_max_results")]
    #[schemars(description = "Máximo de valores de retorno a serializar (1-64). Por defecto 16.")]
    pub max_results: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InspectParams {
    #[serde(default)]
    #[schemars(
        description = "Ruta con puntos. Vacía inspecciona _G. Ejemplos: \"player.GetAll\", \"game\", \"$ref:r1\"."
    )]
    pub path: String,
    #[serde(default = "default_depth")]
    #[schemars(description = "Profundidad de tablas anidadas (0-3). Por defecto 3.")]
    pub depth: u32,
    #[serde(default = "default_max_items")]
    #[schemars(description = "Máximo de entradas por tabla (1-1000). Por defecto 100.")]
    pub max_items: usize,
    #[serde(default)]
    #[schemars(description = "Filtro de subcadena sobre los nombres de campo (solo tablas).")]
    pub filter: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReleaseParams {
    #[schemars(description = "Identificador devuelto en un campo $ref, por ejemplo \"r3\".")]
    pub reference: String,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ClickParams {
    #[schemars(description = "Screen X in pixels, from the left.")]
    pub x: i32,
    #[schemars(description = "Screen Y in pixels, from the top.")]
    pub y: i32,
    #[serde(default = "default_button")]
    #[schemars(description = "left or right.")]
    pub button: String,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TextParams {
    #[schemars(description = "Text appended to the currently focused text entry.")]
    pub text: String,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KeyParams {
    #[schemars(description = "KEY enum name without prefix, e.g. ENTER, TAB, ESCAPE, UP or A. Sent to focused VGUI, not gameplay bindings.")]
    pub key: String,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InputParams {
    #[schemars(description = "Gameplay buttons: attack, attack2, use, reload, duck, jump, sprint, walk (1-8 buttons).")]
    pub buttons: Vec<String>,
    #[schemars(description = "How long to hold buttons in seconds, > 0 and <= 10. Use 0.1 for a short press.")]
    pub seconds: f64,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MoveParams {
    #[schemars(description = "Forward speed, -10000 to 10000 (typical: 400).")]
    pub forward: f64,
    #[schemars(description = "Side speed, -10000 to 10000 (typical: 400).")]
    pub side: f64,
    #[schemars(description = "Duration in seconds, > 0 and <= 10.")]
    pub seconds: f64,
    #[serde(default)]
    pub jump: bool,
}

#[cfg(feature = "client")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LookParams {
    pub pitch: f64,
    pub yaw: f64,
}

#[cfg(feature = "client")]
fn default_button() -> String {
    "left".into()
}

fn default_max_results() -> usize {
    16
}

fn default_depth() -> u32 {
    3
}

fn default_max_items() -> usize {
    100
}

#[cfg(feature = "client")]
#[tool_router]
impl GmodMcp {
    #[tool(
        description = "Ejecuta código Lua arbitrario en el servidor y devuelve todos los valores de retorno. Es control total del servidor."
    )]
    async fn lua_eval(
        &self,
        Parameters(params): Parameters<EvalParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Eval { code: params.code }).await
    }

    #[tool(
        description = "Llama a una función Lua por ruta (\"game.GetMap\", \"$ref:r1.Kick\") con argumentos JSON y devuelve sus resultados."
    )]
    async fn lua_call(
        &self,
        Parameters(params): Parameters<CallParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Call {
            path: params.path,
            args: params.args,
            max_results: params.max_results,
        })
        .await
    }

    #[tool(
        description = "Inspecciona un valor Lua: globales de _G, tablas, funciones o referencias. Devuelve JSON y $ref para valores opacos."
    )]
    async fn lua_inspect(
        &self,
        Parameters(params): Parameters<InspectParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Inspect {
            path: params.path,
            depth: params.depth,
            max_items: params.max_items,
            filter: params.filter,
        })
        .await
    }

    #[tool(description = "Libera una referencia $ref creada por lua_inspect o por un resultado anterior.")]
    async fn lua_release(
        &self,
        Parameters(params): Parameters<ReleaseParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Release {
            reference: params.reference,
        })
        .await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Capture the client's final rendered frame as a JPEG image. Requires the game to render frames; the escape menu may block capture.")]
    async fn screenshot(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        let started = submit(client_call("request_screenshot", vec![])).await;
        if let Err(message) = started {
            return Ok(CallToolResult::error(vec![ContentBlock::text(message)]));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut image = String::new();
        loop {
            if Instant::now() >= deadline {
                let _ = submit(client_call("cancel_screenshot", vec![])).await;
                return Ok(CallToolResult::error(vec![ContentBlock::text("no rendered frame within 5 seconds")]));
            }
            if image.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            match submit(client_call("take_screenshot", vec![json!(image.len() + 1)])).await {
                Ok(value) => {
                    let result = &value["results"][0];
                    if let Some(error) = result["error"].as_str() {
                        return Ok(CallToolResult::error(vec![ContentBlock::text(error)]));
                    }
                    if let Some(data) = result["data"].as_str() {
                        image.push_str(data);
                        if result["done"] == true {
                            return Ok(CallToolResult::success(vec![screenshot_content(image)]));
                        }
                    }
                }
                Err(message) => return Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
            }
        }
    }

    #[cfg(feature = "client")]
    #[tool(description = "Inspect visible VGUI panels: class, name, text, screen coordinates, dimensions, keyboard focus and screen size (up to 150 panels).")]
    async fn ui_tree(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("ui_tree", vec![])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Move the client cursor and click a screen coordinate on an open VGUI panel (left or right button).")]
    async fn ui_click(&self, Parameters(p): Parameters<ClickParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("click", vec![json!(p.x), json!(p.y), json!(p.button)])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Append text to the currently focused VGUI text entry. Does not synthesize physical keyboard events.")]
    async fn ui_type(&self, Parameters(p): Parameters<TextParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("type_text", vec![json!(p.text)])).await
    }

    #[tool(description = "Press, type and release a KEY enum on the focused VGUI panel (e.g. ENTER, TAB, BACKSPACE, UP). Does not trigger gameplay key bindings.")]
    async fn ui_key(&self, Parameters(p): Parameters<KeyParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("key", vec![json!(p.key)])).await
    }

    #[tool(description = "Hold gameplay inputs (attack, attack2, use, reload, duck, jump, sprint, walk) in StartCommand for at most 10 seconds. Automatically releases; movement_stop cancels them.")]
    async fn player_input(&self, Parameters(p): Parameters<InputParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        if !p.seconds.is_finite() {
            return Ok(CallToolResult::error(vec![ContentBlock::text("duration must be finite")]));
        }
        run(client_call("press", vec![json!(p.buttons), json!(p.seconds)])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Move the local player with forward/side speed and optional jump for at most 10 seconds; automatically stops. Use movement_stop to stop sooner.")]
    async fn movement_start(&self, Parameters(p): Parameters<MoveParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        if !p.forward.is_finite() || !p.side.is_finite() || !p.seconds.is_finite() {
            return Ok(CallToolResult::error(vec![ContentBlock::text("movement values must be finite")]));
        }
        run(client_call("move", vec![json!(p.forward), json!(p.side), json!(p.seconds), json!(p.jump)])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Stop movement and release gameplay buttons started by movement_start or player_input immediately.")]
    async fn movement_stop(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("stop", vec![])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Set the local player's view pitch (-89 to 89) and yaw (-360 to 360) in degrees.")]
    async fn look(&self, Parameters(p): Parameters<LookParams>) -> Result<CallToolResult, rmcp::ErrorData> {
        if !p.pitch.is_finite() || !p.yaw.is_finite() {
            return Ok(CallToolResult::error(vec![ContentBlock::text("angles must be finite")]));
        }
        run(client_call("look", vec![json!(p.pitch), json!(p.yaw)])).await
    }

    #[cfg(feature = "client")]
    #[tool(description = "Read the local player's map, position, health, view, active weapon, cursor and active movement.")]
    async fn client_state(&self) -> Result<CallToolResult, rmcp::ErrorData> {
        run(client_call("state", vec![])).await
    }
}

#[cfg(not(feature = "client"))]
#[tool_router]
impl GmodMcp {
    #[tool(description = "Ejecuta código Lua arbitrario en el servidor y devuelve todos los valores de retorno.")]
    async fn lua_eval(
        &self,
        Parameters(params): Parameters<EvalParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Eval { code: params.code }).await
    }

    #[tool(description = "Llama a una función Lua por ruta con argumentos JSON y devuelve sus resultados.")]
    async fn lua_call(
        &self,
        Parameters(params): Parameters<CallParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Call {
            path: params.path,
            args: params.args,
            max_results: params.max_results,
        }).await
    }

    #[tool(description = "Inspecciona globales Lua, tablas, funciones o referencias.")]
    async fn lua_inspect(
        &self,
        Parameters(params): Parameters<InspectParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Inspect {
            path: params.path,
            depth: params.depth,
            max_items: params.max_items,
            filter: params.filter,
        }).await
    }

    #[tool(description = "Libera una referencia $ref anterior.")]
    async fn lua_release(
        &self,
        Parameters(params): Parameters<ReleaseParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        run(Request::Release { reference: params.reference }).await
    }
}

#[cfg(feature = "client")]
fn screenshot_content(mut image: String) -> ContentBlock {
    image.retain(|character| !character.is_ascii_whitespace());
    ContentBlock::image(image, "image/jpeg")
}

#[cfg(feature = "client")]
fn client_call(action: &str, args: Vec<Value>) -> Request {
    Request::Call { path: format!("gmod_mcp_client.{action}"), args, max_results: 1 }
}

async fn run(request: Request) -> Result<CallToolResult, rmcp::ErrorData> {
    match submit(request).await {
        Ok(value) => Ok(CallToolResult::structured(value)),
        Err(message) => Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "gmod-mcp",
    version = "0.1.0",
    instructions = "Acceso directo al estado Lua de Garry's Mod en el proceso actual (servidor o cliente). Para probar addons en el cliente usa screenshot, ui_tree, ui_click, ui_type, ui_key, player_input, movement_start, movement_stop, look y client_state. Las funciones y objetos opacos se devuelven como $ref; para llamar a un método pasa el objeto como primer argumento. lua_eval puede congelar el juego: evita bucles infinitos y código bloqueante."
)]
impl ServerHandler for GmodMcp {}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_schema_defaults() {
        assert_eq!(super::default_max_results(), 16);
        assert_eq!(super::default_depth(), 3);
        assert_eq!(super::default_max_items(), 100);
    }

    #[cfg(feature = "client")]
    #[test]
    fn screenshot_returns_inline_base64() {
        let content = super::screenshot_content("/9j/\r\n4AAQ \n/9k=".into());
        let value = serde_json::to_value(content).unwrap();
        assert_eq!(value["data"], "/9j/4AAQ/9k=");
        assert_eq!(value["mimeType"], "image/jpeg");
    }
}
