//! gmod-mcp-host: MCP servidor externo (stdio), independiente del proceso de Garry's Mod.
//!
//! A diferencia del módulo in-game (`gmsv_gmod_mcp`), este proceso sigue
//! funcionando cuando el servidor dedicado está apagado: permite consultar su
//! estado, arrancarlo, pararlo, reiniciarlo y leer sus logs. Es la pieza de
//! "host" del proyecto; no incluye herramientas de cliente (sin ventana,
//! capturas ni entrada de SO), porque vive en la máquina del servidor.
//!
//! La configuración viene solo por variables de entorno (ver README), nunca
//! por argumentos de las herramientas: un agente no puede pedir un comando
//! arbitrario, solo invocar arranque/parada sobre el comando ya configurado.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

const SERVER_NAME: &str = "gmod-mcp-host";
const DEFAULT_PROTOCOL: &str = "2025-03-26";
const TICKS_PER_SEC: f64 = 100.0;

#[derive(Debug, Clone)]
struct Config {
    start_cmd: Option<String>,
    stop_cmd: Option<String>,
    workdir: Option<String>,
    log_file: Option<String>,
    process_match: String,
    port: u16,
    start_timeout_secs: u64,
    stop_timeout_secs: u64,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn parse_u16(name: &str, default: u16) -> u16 {
    env_nonempty(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

fn parse_u64(name: &str, default: u64) -> u64 {
    env_nonempty(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

impl Config {
    fn from_env() -> Self {
        Self {
            start_cmd: env_nonempty("GMOD_HOST_START_CMD"),
            stop_cmd: env_nonempty("GMOD_HOST_STOP_CMD"),
            workdir: env_nonempty("GMOD_HOST_WORKDIR"),
            log_file: env_nonempty("GMOD_HOST_LOG_FILE"),
            process_match: env_nonempty("GMOD_HOST_PROCESS_MATCH")
                .unwrap_or_else(|| "srcds".to_string()),
            port: parse_u16("GMOD_HOST_PORT", 27015),
            start_timeout_secs: parse_u64("GMOD_HOST_START_TIMEOUT", 30),
            stop_timeout_secs: parse_u64("GMOD_HOST_STOP_TIMEOUT", 15),
        }
    }

    /// Configuración efectiva sin volcar comandos configurados, que pueden
    /// contener secretos (p. ej. `+sv_setsteamaccount`).
    fn redacted(&self) -> Value {
        json!({
            "start_cmd_configured": self.start_cmd.is_some(),
            "stop_cmd_configured": self.stop_cmd.is_some(),
            "workdir": self.workdir,
            "log_file": self.log_file,
            "process_match": self.process_match,
            "port": self.port,
            "start_timeout_secs": self.start_timeout_secs,
            "stop_timeout_secs": self.stop_timeout_secs,
        })
    }
}

#[derive(Debug, Clone)]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    comm: String,
    cmdline: String,
    uptime_secs: Option<f64>,
    cpu_time_secs: Option<f64>,
    rss_mb: Option<f64>,
}

impl ProcInfo {
    fn to_json(&self) -> Value {
        json!({
            "pid": self.pid,
            "ppid": self.ppid,
            "name": self.comm,
            "command": truncate(&self.cmdline, 300),
            "uptime_secs": self.uptime_secs,
            "cpu_time_secs": self.cpu_time_secs,
            "rss_mb": self.rss_mb,
        })
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(unix)]
fn read_proc(pid: u32) -> Option<ProcInfo> {
    let base = format!("/proc/{pid}");
    let comm = std::fs::read_to_string(format!("{base}/comm"))
        .ok()?
        .trim()
        .to_string();
    let cmdline_raw = std::fs::read(format!("{base}/cmdline")).unwrap_or_default();
    let cmdline = String::from_utf8_lossy(&cmdline_raw)
        .replace('\0', " ")
        .trim()
        .to_string();

    let (mut ppid, mut uptime_secs, mut cpu_time_secs) = (0u32, None, None);
    if let Ok(stat) = std::fs::read_to_string(format!("{base}/stat")) {
        // stat: pid (comm) state ppid ... utime stime ... starttime
        if let Some(close) = stat.rfind(')') {
            let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
            // rest[0] = state, rest[1] = ppid, rest[11] = utime,
            // rest[12] = stime, rest[19] = starttime (en ticks desde el boot)
            if rest.len() > 19 {
                ppid = rest[1].parse().unwrap_or(0);
                let utime: f64 = rest[11].parse().unwrap_or(0.0);
                let stime: f64 = rest[12].parse().unwrap_or(0.0);
                cpu_time_secs = Some((utime + stime) / TICKS_PER_SEC);
                if let Ok(uptime_total) = std::fs::read_to_string("/proc/uptime") {
                    if let Ok(boot_secs) = uptime_total.split_whitespace().next()
                        .and_then(|v| v.parse::<f64>().ok()).ok_or(())
                    {
                        let start_secs: f64 = rest[19].parse().unwrap_or(0.0);
                        uptime_secs = Some((boot_secs - start_secs / TICKS_PER_SEC).max(0.0));
                    }
                }
            }
        }
    }

    let rss_mb = std::fs::read_to_string(format!("{base}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map(|kb| (kb / 1024.0 * 10.0).round() / 10.0);

    Some(ProcInfo {
        pid,
        ppid,
        comm,
        cmdline,
        uptime_secs,
        cpu_time_secs,
        rss_mb,
    })
}

#[cfg(unix)]
fn find_processes(process_match: &str) -> Vec<ProcInfo> {
    let me = std::process::id();
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Some(info) = read_proc(pid) else {
            continue;
        };
        if info.comm == process_match || info.cmdline.contains(process_match) {
            found.push(info);
        }
    }
    found.sort_by_key(|p| p.pid);
    found
}

/// ¿Hay un socket UDP/TCP en escucha para `port` según /proc/net/{udp,tcp}*?
/// Es una función pura sobre el contenido del archivo para poder testearla.
fn port_listening_in(content: &str, port: u16) -> bool {
    let port_hex = format!("{:04X}", port);
    for line in content.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let _sl = fields.next();
        let Some(local) = fields.next() else { continue };
        if local.rsplit(':').next() == Some(port_hex.as_str()) {
            return true;
        }
    }
    false
}

#[cfg(unix)]
fn port_listening(port: u16) -> bool {
    ["udp", "udp6", "tcp", "tcp6"].iter().any(|kind| {
        std::fs::read_to_string(format!("/proc/net/{kind}"))
            .map(|c| port_listening_in(&c, port))
            .unwrap_or(false)
    })
}

#[cfg(not(unix))]
fn find_processes(process_match: &str) -> Vec<ProcInfo> {
    // Windows: tasklist en CSV. El nombre de imagen habitual es srcds.exe.
    let image = if process_match.ends_with(".exe") {
        process_match.to_string()
    } else {
        format!("{process_match}.exe")
    };
    let output = std::process::Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut found = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.trim().trim_matches('"').split("\",\"").collect();
        if parts.len() >= 2 {
            if let Ok(pid) = parts[1].trim_matches('"').trim().parse::<u32>() {
                if pid != std::process::id() {
                    found.push(ProcInfo {
                        pid,
                        ppid: 0,
                        comm: parts[0].trim_matches('"').to_string(),
                        cmdline: parts.join(" "),
                        uptime_secs: None,
                        cpu_time_secs: None,
                        rss_mb: None,
                    });
                }
            }
        }
    }
    found
}

#[cfg(not(unix))]
fn port_listening(port: u16) -> bool {
    // Si no se puede enlazar el puerto UDP, algo ya lo está usando.
    std::net::UdpSocket::bind(("127.0.0.1", port)).is_err()
}

#[cfg(unix)]
fn signal(pid: u32, sig: &str) -> bool {
    std::process::Command::new("kill")
        .args([sig, &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn signal(pid: u32, _sig: &str) -> bool {
    std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn wait_until_stopped(cfg: &Config, timeout: Duration) -> Vec<ProcInfo> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = find_processes(&cfg.process_match);
        if remaining.is_empty() || Instant::now() >= deadline {
            return remaining;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn do_stop(cfg: &Config) -> Value {
    let before = find_processes(&cfg.process_match);
    if before.is_empty() {
        return json!({
            "stopped": true,
            "already_stopped": true,
            "pids_before": [],
            "message": "no se encontró ningún proceso del servidor",
        });
    }
    let pids_before: Vec<u32> = before.iter().map(|p| p.pid).collect();

    let used_stop_cmd = if let Some(cmd) = &cfg.stop_cmd {
        run_configured(cfg, cmd);
        true
    } else {
        // Wrappers primero (padres): si solo muere el binario, el wrapper
        // tipo srcds_run lo relanza automáticamente.
        let pid_set: HashSet<u32> = pids_before.iter().copied().collect();
        let mut ordered = before.clone();
        ordered.sort_by_key(|p| if pid_set.contains(&p.ppid) { 0 } else { 1 });
        for proc in &ordered {
            signal(proc.pid, "-TERM");
        }
        false
    };

    let mut remaining =
        wait_until_stopped(cfg, Duration::from_secs(cfg.stop_timeout_secs));
    if !remaining.is_empty() {
        for proc in &remaining {
            signal(proc.pid, "-KILL");
        }
        remaining = wait_until_stopped(cfg, Duration::from_secs(5));
    }

    json!({
        "stopped": remaining.is_empty(),
        "used_stop_cmd": used_stop_cmd,
        "pids_before": pids_before,
        "remaining_pids": remaining.iter().map(|p| p.pid).collect::<Vec<_>>(),
    })
}

fn run_configured(cfg: &Config, cmd: &str) {
    let mut command = shell_command(cmd);
    if let Some(workdir) = &cfg.workdir {
        command.current_dir(workdir);
    }
    let _ = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(unix)]
fn shell_command(cmd: &str) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.args(["-c", cmd]);
    c
}

#[cfg(not(unix))]
fn shell_command(cmd: &str) -> std::process::Command {
    let mut c = std::process::Command::new("cmd");
    c.args(["/C", cmd]);
    c
}

fn do_start(cfg: &Config) -> Value {
    let existing = find_processes(&cfg.process_match);
    if !existing.is_empty() {
        return json!({
            "started": false,
            "already_running": true,
            "pids": existing.iter().map(|p| p.pid).collect::<Vec<_>>(),
        });
    }
    let Some(start_cmd) = &cfg.start_cmd else {
        return json!({
            "started": false,
            "error": "GMOD_HOST_START_CMD no está configurado; \
                      defínelo en el bloque environment del MCP externo \
                      (ver la sección «MCP externo (host)» del README)",
        });
    };

    let mut spawned = spawn_detached(cfg, start_cmd);
    let launcher_pid = spawned.as_ref().map(|child| child.id());
    if let Some(mut child) = spawned.take() {
        // No esperamos al lanzador: debe seguir vivo tras esta llamada.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }

    let deadline = Instant::now() + Duration::from_secs(cfg.start_timeout_secs);
    loop {
        let procs = find_processes(&cfg.process_match);
        if !procs.is_empty() {
            return json!({
                "started": true,
                "launcher_pid": launcher_pid,
                "pids": procs.iter().map(|p| p.pid).collect::<Vec<_>>(),
                "processes": procs.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
            });
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    json!({
        "started": false,
        "launcher_pid": launcher_pid,
        "error": format!(
            "el comando de arranque no produjo ningún proceso «{}» en {} s; \
             revisa el log{}",
            cfg.process_match,
            cfg.start_timeout_secs,
            cfg.log_file
                .as_ref()
                .map(|p| format!(" ({p})"))
                .unwrap_or_default()
        ),
    })
}

#[cfg(unix)]
fn spawn_detached(cfg: &Config, cmd: &str) -> Option<std::process::Child> {
    use std::fs::OpenOptions;

    let null_file = || {
        OpenOptions::new()
            .write(true)
            .open(if cfg!(target_os = "windows") {
                "NUL"
            } else {
                "/dev/null"
            })
            .or_else(|_| OpenOptions::new().write(true).open("/dev/null"))
    };
    let (stdout_file, stderr_file) = match &cfg.log_file {
        Some(path) => match OpenOptions::new().create(true).append(true).open(path) {
            Ok(file) => {
                let err_file = file.try_clone().unwrap_or_else(|_| {
                    null_file().expect("reservar /dev/null para el log del host")
                });
                (file, err_file)
            }
            Err(_) => {
                let out = null_file().expect("reservar /dev/null para el host");
                let err = out.try_clone().unwrap_or_else(|_| {
                    null_file().expect("reservar /dev/null para el host")
                });
                (out, err)
            }
        },
        None => {
            let out = null_file().expect("reservar /dev/null para el host");
            let err = out
                .try_clone()
                .unwrap_or_else(|_| null_file().expect("reservar /dev/null para el host"));
            (out, err)
        }
    };

    // setsid desacopla la sesión del lanzador MCP para que el servidor
    // sobreviva aunque OpenCode cierre este proceso.
    let mut cmd_sets = std::process::Command::new("setsid");
    cmd_sets.args(["-w", "sh", "-c", cmd]);
    apply_stdio(&mut cmd_sets, cfg, stdout_file, stderr_file);
    if let Ok(child) = cmd_sets.spawn() {
        return Some(child);
    }
    let mut cmd_sh = shell_command(cmd);
    let null_file2 = null_file().expect("reservar /dev/null para el host");
    let null_file3 = null_file2
        .try_clone()
        .unwrap_or_else(|_| null_file().expect("reservar /dev/null para el host"));
    apply_stdio(&mut cmd_sh, cfg, null_file2, null_file3);
    cmd_sh.spawn().ok()
}

#[cfg(unix)]
fn apply_stdio(
    command: &mut std::process::Command,
    cfg: &Config,
    stdout: std::fs::File,
    stderr: std::fs::File,
) {
    if let Some(workdir) = &cfg.workdir {
        command.current_dir(workdir);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(stdout))
        .stderr(std::process::Stdio::from(stderr));
}

#[cfg(not(unix))]
fn spawn_detached(cfg: &Config, cmd: &str) -> Option<std::process::Child> {
    let mut command = shell_command(cmd);
    if let Some(workdir) = &cfg.workdir {
        command.current_dir(workdir);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
}

fn do_status(cfg: &Config) -> Value {
    let procs = find_processes(&cfg.process_match);
    json!({
        "running": !procs.is_empty(),
        "processes": procs.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
        "port": cfg.port,
        "port_in_use": port_listening(cfg.port),
        "config": cfg.redacted(),
    })
}

fn do_logs(cfg: &Config, args: &Value) -> Result<Value, String> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| cfg.log_file.clone())
        .ok_or_else(|| {
            "sin archivo de log: define GMOD_HOST_LOG_FILE o pasa path".to_string()
        })?;
    let lines = args
        .get("lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(100)
        .clamp(1, 1000) as usize;

    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("no se pudo abrir {path}: {e}"))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let window = len.min(2_000_000);
    if window < len {
        file.seek(SeekFrom::End(-(window as i64)))
            .map_err(|e| format!("no se pudo leer {path}: {e}"))?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| format!("no se pudo leer {path}: {e}"))?;
    let text = String::from_utf8_lossy(&buf);
    let tail: Vec<&str> = text.lines().rev().take(lines).collect::<Vec<_>>()
        .into_iter().rev().collect();
    Ok(json!({
        "path": path,
        "lines": tail.len(),
        "text": tail.join("\n"),
    }))
}

fn tools() -> Value {
    json!([
        {
            "name": "host_status",
            "description": "Estado del proceso del servidor de GMod fuera del juego: si corre, pids, tiempo de actividad, CPU/RAM (Linux) y puerto en uso. Funciona con el servidor apagado.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "host_start",
            "description": "Arranca el servidor de GMod con el comando configurado (GMOD_HOST_START_CMD). Si ya corre, no lo duplica.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "host_stop",
            "description": "Para el servidor de GMod (comando de parada configurado o SIGTERM/SIGKILL a los procesos coincidentes, wrappers incluidos).",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "host_restart",
            "description": "Reinicia el servidor de GMod: parada completa seguida de arranque.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "host_logs",
            "description": "Últimas líneas del log de consola configurado (GMOD_HOST_LOG_FILE) o de la ruta indicada.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lines": {"type": "integer", "minimum": 1, "maximum": 1000, "default": 100},
                    "path": {"type": "string"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "host_config",
            "description": "Configuración efectiva del MCP externo, con los comandos configurados redactados (solo se indica si existen).",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }
    ])
}

fn tool_result(payload: Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": payload,
        "isError": is_error,
    })
}

fn json_rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message},
    })
}

fn call_tool(cfg: &Config, name: &str, args: &Value) -> Value {
    match name {
        "host_status" => tool_result(do_status(cfg), false),
        "host_start" => {
            let result = do_start(cfg);
            let failed = result.get("started").and_then(|v| v.as_bool()) == Some(false);
            tool_result(result, failed)
        }
        "host_stop" => {
            let result = do_stop(cfg);
            let failed = result.get("stopped").and_then(|v| v.as_bool()) == Some(false);
            tool_result(result, failed)
        }
        "host_restart" => {
            let stopped = do_stop(cfg);
            if stopped.get("stopped").and_then(|v| v.as_bool()) != Some(true) {
                return tool_result(json!({
                    "restarted": false,
                    "stop": stopped,
                    "error": "no se pudo parar el servidor; no se intentó arrancar",
                }), true);
            }
            let started = do_start(cfg);
            let ok = started.get("started").and_then(|v| v.as_bool()) == Some(true);
            tool_result(json!({
                "restarted": ok,
                "stop": stopped,
                "start": started,
            }), !ok)
        }
        "host_logs" => match do_logs(cfg, args) {
            Ok(payload) => tool_result(payload, false),
            Err(e) => tool_result(json!({"error": e}), true),
        },
        "host_config" => tool_result(cfg.redacted(), false),
        other => tool_result(json!({"error": format!("herramienta desconocida: {other}")}), true),
    }
}

/// Devuelve la respuesta JSON-RPC, o `None` para notificaciones (sin `id`).
fn handle(cfg: &Config, request: &Value) -> Option<Value> {
    let method = request.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = request.get("id").cloned();
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_PROTOCOL)
                .to_string();
            Some(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": {
                    "protocolVersion": protocol,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Proceso externo al servidor de GMod: funciona con el servidor apagado. \
                                     Usa host_status para comprobar, host_start/host_stop/host_restart para el ciclo \
                                     de vida y host_logs para el diagnóstico previo al arranque. Cuando el servidor \
                                     ya corre, el estado interno del juego lo expone el MCP in-game (gmod-server)."
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {},
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {"tools": tools()},
        })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": call_tool(cfg, name, &args),
            }))
        }
        _ => {
            // Notificaciones (sin id) se ignoran; métodos desconocidos con
            // id reciben el error -32601 estándar.
            id.map(|id| json_rpc_error(&id, -32601, &format!("método no soportado: {method}")))
        }
    }
}

fn main() {
    let cfg = Config::from_env();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in BufReader::new(stdin.lock()).lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(line) {
            Ok(request) => handle(&cfg, &request),
            Err(e) => Some(json_rpc_error(
                &Value::Null,
                -32700,
                &format!("JSON inválido: {e}"),
            )),
        };
        if let Some(response) = response {
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            start_cmd: Some("start-secret".to_string()),
            stop_cmd: None,
            workdir: None,
            log_file: Some("/no/existe/gmod-host-test.log".to_string()),
            process_match: "proceso-que-no-existe-xyz".to_string(),
            port: 1,
            start_timeout_secs: 1,
            stop_timeout_secs: 1,
        }
    }

    #[test]
    fn initialize_echoes_protocol_and_identity() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26"}
        });
        let res = handle(&cfg, &req).unwrap();
        assert_eq!(res["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(res["result"]["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn notifications_have_no_response() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "method": "notifications/initialized", "params": {}
        });
        assert!(handle(&cfg, &req).is_none());
    }

    #[test]
    fn unknown_method_is_minus_32601() {
        let cfg = test_config();
        let req = json!({"jsonrpc": "2.0", "id": 7, "method": "nope", "params": {}});
        let res = handle(&cfg, &req).unwrap();
        assert_eq!(res["error"]["code"], -32601);
        assert_eq!(res["id"], 7);
    }

    #[test]
    fn tool_list_only_has_host_tools() {
        let cfg = test_config();
        let req = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
        let res = handle(&cfg, &req).unwrap();
        let names: Vec<&str> = res["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            ["host_status", "host_start", "host_stop", "host_restart", "host_logs", "host_config"]
        );
        assert!(names.iter().all(|n| !n.contains("screenshot") && !n.starts_with("os_")));
    }

    #[test]
    fn status_of_absent_process_reports_not_running() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "host_status", "arguments": {}}
        });
        let res = handle(&cfg, &req).unwrap();
        assert_eq!(res["result"]["structuredContent"]["running"], false);
    }

    #[test]
    fn unknown_tool_is_tool_error() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {"name": "screenshot", "arguments": {}}
        });
        let res = handle(&cfg, &req).unwrap();
        assert_eq!(res["result"]["isError"], true);
    }

    #[test]
    fn logs_of_missing_file_is_tool_error() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {"name": "host_logs", "arguments": {"lines": 10}}
        });
        let res = handle(&cfg, &req).unwrap();
        assert_eq!(res["result"]["isError"], true);
    }

    #[test]
    fn config_redacts_configured_commands() {
        let cfg = test_config();
        let req = json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {"name": "host_config", "arguments": {}}
        });
        let res = handle(&cfg, &req).unwrap();
        let text = res["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("start-secret"));
        assert_eq!(
            res["result"]["structuredContent"]["start_cmd_configured"],
            true
        );
    }

    #[test]
    fn port_parsing_matches_proc_net_udp() {
        let content = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
                       10: 00000000:6987 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 42 2 0000000000000000 0\n";
        assert!(port_listening_in(content, 27015));
        assert!(!port_listening_in(content, 27016));
    }
}
