use gmod::lua::State;
use serde_json::Value;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const MAX_QUEUE: usize = 64;
const JOBS_PER_TICK: usize = 8;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STALLED_AFTER_MS: u64 = 10_000;

struct Job {
    request: crate::lua::Request,
    reply: oneshot::Sender<Result<Value, String>>,
    generation: u64,
}

static QUEUE: OnceLock<Mutex<VecDeque<Job>>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
static LAST_PUMP_MS: AtomicU64 = AtomicU64::new(0);
static PUMP_INSTALLED: AtomicBool = AtomicBool::new(false);
// Bumped on every Lua state teardown (map change / disconnect) so queued jobs
// and $refs from the dead state can be told apart from the new one.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn queue() -> &'static Mutex<VecDeque<Job>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn now_ms() -> u64 {
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

pub fn mark_installed() {
    PUMP_INSTALLED.store(true, Ordering::Relaxed);
    LAST_PUMP_MS.store(now_ms(), Ordering::Relaxed);
}

pub fn mark_removed() {
    PUMP_INSTALLED.store(false, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    // Drop pending jobs: their senders close, so waiters fail fast instead of
    // hanging until timeout or executing against the next map's Lua state.
    queue().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub async fn submit(request: crate::lua::Request) -> Result<Value, String> {
    if !PUMP_INSTALLED.load(Ordering::Relaxed) {
        return Err("el hook Think no está instalado; el módulo no puede ejecutar Lua".into());
    }
    if now_ms().saturating_sub(LAST_PUMP_MS.load(Ordering::Relaxed)) > STALLED_AFTER_MS {
        return Err("el servidor no responde (Think detenido); petición rechazada".into());
    }

    let generation = generation();
    let (reply, response) = oneshot::channel();
    {
        let mut queue = queue().lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MAX_QUEUE {
            return Err("cola de peticiones Lua llena".into());
        }
        queue.push_back(Job { request, reply, generation });
    }

    match tokio::time::timeout(REQUEST_TIMEOUT, response).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("gmod-mcp se cerró antes de ejecutar la petición".into()),
        Err(_) => Err("timeout: el servidor no ejecutó la petición Lua en 30s".into()),
    }
}

/// Runs queued requests. Registered as the `Think` hook so it executes on the Lua thread.
pub unsafe extern "C-unwind" fn pump(lua: State) -> i32 {
    LAST_PUMP_MS.store(now_ms(), Ordering::Relaxed);

    for _ in 0..JOBS_PER_TICK {
        let job = {
            let mut queue = queue().lock().unwrap_or_else(|e| e.into_inner());
            queue.pop_front()
        };
        let Some(job) = job else { break };
        if job.generation != generation() || job.reply.is_closed() {
            continue;
        }

        let top = lua.get_top();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| crate::lua::execute(lua, job.request)));
        lua.set_top(top);

        let result = match outcome {
            Ok(result) => result,
            Err(payload) => Err(format!("panic en gmod-mcp: {}", panic_message(&payload))),
        };
        let _ = job.reply.send(result);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_drains_queue_and_bumps_generation() {
        let before = generation();
        let (reply, mut response) = oneshot::channel();
        queue().lock().unwrap().push_back(Job {
            request: crate::lua::Request::Eval { code: "return 1".into() },
            reply,
            generation: before,
        });

        mark_removed();

        assert_eq!(generation(), before + 1);
        assert!(queue().lock().unwrap().is_empty());
        assert!(response.try_recv().is_err()); // sender dropped by the drain
    }
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "error interno".to_string()
    }
}
