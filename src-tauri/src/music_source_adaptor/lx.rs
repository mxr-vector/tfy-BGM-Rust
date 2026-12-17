//! LX 音源脚本兼容层：在独立线程的 QuickJS 运行时中执行 `lx-music-source`
//! 风格的脚本，实现 `globalThis.lx` 的 `request` / `on` / `send` / `utils`
//! 与定时器，并把 `musicUrl` 动作适配成 Rust 异步调用。
//!
//! 每个平台一个独立线程与独立运行时；一个脚本崩溃、卡死或初始化失败只会
//! 影响该平台，不影响其它音源。

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use md5::{Digest, Md5};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use rquickjs::{Context, Ctx, Function, Runtime};
use serde_json::{Map, Value as JsonValue, json};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use crate::music_source_adaptor::SourcePlugin;
use crate::music_source_adaptor::http;

const PRELUDE: &str = include_str!("lx_prelude.js");
const INIT_TIMEOUT: Duration = Duration::from_secs(8);
const INVOKE_TIMEOUT: Duration = Duration::from_secs(25);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_HTTP_BODY: usize = 8 * 1024 * 1024;

enum WorkerMsg {
    HttpDone(u32, String),
    Command(LxCommand),
}

pub enum LxCommand {
    Resolve {
        action: String,
        source: String,
        info: JsonValue,
        reply: oneshot::Sender<Result<JsonValue, String>>,
    },
}

#[derive(Default)]
struct HostState {
    events: HashMap<String, JsonValue>,
    invokes: HashMap<u32, Result<JsonValue, String>>,
}

pub struct LxWorker {
    tx: Sender<WorkerMsg>,
}

impl LxWorker {
    pub async fn spawn(
        plugin: SourcePlugin,
        script: String,
        handle: Handle,
    ) -> Result<Arc<Self>, String> {
        tokio::task::spawn_blocking(move || Self::spawn_blocking(plugin, script, handle))
            .await
            .map_err(|_| "音源运行时启动失败".to_owned())?
    }

    fn spawn_blocking(
        plugin: SourcePlugin,
        script: String,
        handle: Handle,
    ) -> Result<Arc<Self>, String> {
        let (msg_tx, msg_rx) = mpsc::channel::<WorkerMsg>();
        let (init_tx, init_rx) = mpsc::channel::<Result<JsonValue, String>>();
        let thread_tx = msg_tx.clone();
        thread::Builder::new()
            .name(format!("lx-source-{}", plugin.id))
            .spawn(move || run_worker(plugin, script, handle, thread_tx, msg_rx, init_tx))
            .map_err(|error| format!("无法创建音源线程：{error}"))?;

        match init_rx.recv_timeout(INIT_TIMEOUT + Duration::from_secs(2)) {
            Ok(Ok(_inited)) => Ok(Arc::new(Self { tx: msg_tx })),
            Ok(Err(error)) => Err(error),
            Err(_) => Err("音源脚本初始化超时".to_owned()),
        }
    }

    pub async fn resolve(
        &self,
        action: &str,
        source: &str,
        info: JsonValue,
    ) -> Result<JsonValue, String> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(WorkerMsg::Command(LxCommand::Resolve {
                action: action.to_owned(),
                source: source.to_owned(),
                info,
                reply,
            }))
            .map_err(|_| "音源运行时已退出".to_owned())?;
        match tokio::time::timeout(INVOKE_TIMEOUT, response).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("音源运行时已退出".to_owned()),
            Err(_) => Err("音源取链超时".to_owned()),
        }
    }
}

fn run_worker(
    plugin: SourcePlugin,
    script: String,
    handle: Handle,
    msg_tx: Sender<WorkerMsg>,
    msg_rx: mpsc::Receiver<WorkerMsg>,
    init_tx: Sender<Result<JsonValue, String>>,
) {
    let mut init = Some(init_tx);
    let result = run_in_context(plugin, script, handle, msg_tx, msg_rx, &mut init);
    if let Err(error) = result {
        if let Some(tx) = init.take() {
            let _ = tx.send(Err(error));
        }
    }
}

fn run_in_context(
    plugin: SourcePlugin,
    script: String,
    handle: Handle,
    msg_tx: Sender<WorkerMsg>,
    msg_rx: mpsc::Receiver<WorkerMsg>,
    init: &mut Option<Sender<Result<JsonValue, String>>>,
) -> Result<(), String> {
    let runtime = Runtime::new().map_err(|error| format!("QuickJS 初始化失败：{error}"))?;
    runtime.set_memory_limit(64 * 1024 * 1024);
    runtime.set_max_stack_size(2 * 1024 * 1024);

    let deadline = Arc::new(Mutex::new(Instant::now() + SCRIPT_TIMEOUT));
    let interrupt_deadline = deadline.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        Instant::now() > *interrupt_deadline.lock().unwrap_or_else(|e| e.into_inner())
    })));

    let context = Context::full(&runtime).map_err(|error| format!("QuickJS 上下文创建失败：{error}"))?;

    let result = context.with(|ctx| -> Result<(), String> {
        let state = Arc::new(Mutex::new(HostState::default()));
        install_host(&ctx, state.clone(), handle.clone(), msg_tx.clone())?;

        let meta = script_meta(&script);
        ctx.eval::<(), _>(format!("globalThis.__lxScriptMeta = {meta};"))
            .map_err(|error| describe_js_error(&ctx, error))?;
        ctx.eval::<(), _>(PRELUDE)
            .map_err(|error| format!("音源兼容层初始化失败：{}", describe_js_error(&ctx, error)))?;
        drain(&ctx);

        eval_script(&ctx, &script, &deadline)?;
        drain(&ctx);

        // 等待脚本发出 inited（部分脚本会先异步拉取配置）。
        let init_deadline = Instant::now() + SCRIPT_TIMEOUT;
        loop {
            run_timers(&ctx);
            drain(&ctx);
            if let Some(inited) = state.lock().ok().and_then(|mut st| st.events.remove("inited")) {
                validate_inited(&inited, plugin)?;
                if let Some(tx) = init.take() {
                    let _ = tx.send(Ok(inited.clone()));
                }
                return steady_loop(&ctx, state.clone(), msg_rx, deadline);
            }
            if Instant::now() >= init_deadline {
                return Err("音源脚本初始化超时（未收到 inited）".to_owned());
            }
            match msg_rx.recv_timeout(Duration::from_millis(5)) {
                Ok(WorkerMsg::HttpDone(id, result)) => deliver_http(&ctx, id, &result),
                Ok(WorkerMsg::Command(_)) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("音源运行时在初始化阶段被中止".to_owned());
                }
            }
        }
    });

    result
}

fn eval_script(ctx: &Ctx<'_>, script: &str, deadline: &Arc<Mutex<Instant>>) -> Result<(), String> {
    if let Ok(mut guard) = deadline.lock() {
        *guard = Instant::now() + SCRIPT_TIMEOUT;
    }
    ctx.eval::<(), _>(script)
        .map_err(|error| format!("音源脚本执行失败：{}", describe_js_error(ctx, error)))
}

fn steady_loop(
    ctx: &Ctx<'_>,
    state: Arc<Mutex<HostState>>,
    msg_rx: mpsc::Receiver<WorkerMsg>,
    deadline: Arc<Mutex<Instant>>,
) -> Result<(), String> {
    struct Active {
        id: u32,
        reply: oneshot::Sender<Result<JsonValue, String>>,
        deadline: Instant,
    }

    let mut active: Option<Active> = None;
    let mut queue: VecDeque<LxCommand> = VecDeque::new();
    let mut next_id: u32 = 0;

    loop {
        run_timers(ctx);
        drain(ctx);

        if let Some(current) = active.as_ref() {
            let result = state
                .lock()
                .ok()
                .and_then(|mut host| host.invokes.remove(&current.id));
            if let Some(result) = result {
                if let Some(done) = active.take() {
                    let _ = done.reply.send(result);
                }
            } else if Instant::now() >= current.deadline {
                if let Some(done) = active.take() {
                    let _ = done.reply.send(Err("音源取链超时".to_owned()));
                }
            }
        }

        if active.is_none() {
            while queue.is_empty() {
                match msg_rx.try_recv() {
                    Ok(WorkerMsg::Command(command)) => queue.push_back(command),
                    Ok(WorkerMsg::HttpDone(id, result)) => deliver_http(ctx, id, &result),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if let Some(LxCommand::Resolve {
                action,
                source,
                info,
                reply,
            }) = queue.pop_front()
            {
                let id = next_id;
                next_id = next_id.wrapping_add(1);
                if let Ok(mut guard) = deadline.lock() {
                    *guard = Instant::now() + INVOKE_TIMEOUT;
                }
                let info_json = info.to_string();
                let invoke_result: rquickjs::Result<()> = ctx
                    .globals()
                    .get::<_, Function>("__lxInvoke")
                    .and_then(|invoke| {
                        invoke.call::<_, ()>((id, action, source, info_json))
                    });
                if let Err(error) = invoke_result {
                    let _ = reply.send(Err(format!(
                        "音源调用失败：{}",
                        describe_js_error(ctx, error)
                    )));
                } else {
                    active = Some(Active {
                        id,
                        reply,
                        deadline: Instant::now() + INVOKE_TIMEOUT,
                    });
                    drain(ctx);
                }
                continue;
            }
        }

        let waiting = if active.is_some() {
            Duration::from_millis(5)
        } else {
            match ctx.eval::<f64, _>("__lxNextTimerDelay()") {
                Ok(delay) if delay >= 0.0 => Duration::from_millis((delay as u64).clamp(1, 50)),
                _ => Duration::from_millis(50),
            }
        };

        match msg_rx.recv_timeout(waiting) {
            Ok(WorkerMsg::HttpDone(id, result)) => deliver_http(ctx, id, &result),
            Ok(WorkerMsg::Command(command)) => queue.push_back(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(done) = active.take() {
                    let _ = done.reply.send(Err("音源运行时已退出".to_owned()));
                }
                return Ok(());
            }
        }
    }
}

fn drain(ctx: &Ctx<'_>) {
    if ctx.drain_jobs().is_err() {
        let _ = ctx.catch();
    }
}

fn run_timers(ctx: &Ctx<'_>) {
    if ctx.eval::<i32, _>("__lxRunDueTimers()").is_err() {
        let _ = ctx.catch();
    }
}

fn deliver_http(ctx: &Ctx<'_>, id: u32, result_json: &str) {
    let result: rquickjs::Result<()> = ctx
        .globals()
        .get::<_, Function>("__lxDeliverHttp")
        .and_then(|deliver| deliver.call::<_, ()>((id, result_json.to_owned())));
    if result.is_err() {
        let _ = ctx.catch();
    }
}

fn install_host(
    ctx: &Ctx<'_>,
    state: Arc<Mutex<HostState>>,
    handle: Handle,
    msg_tx: Sender<WorkerMsg>,
) -> Result<(), String> {
    let globals = ctx.globals();

    let http_handle = handle.clone();
    let http_tx = msg_tx.clone();
    globals
        .set(
            "__hostHttpRequest",
            Function::new(ctx.clone(), move |id: u32, payload: String| {
                let tx = http_tx.clone();
                let handle = http_handle.clone();
                handle.spawn(async move {
                    let result = match serde_json::from_str::<JsonValue>(&payload) {
                        Ok(payload) => perform_http(payload).await,
                        Err(_) => json!({ "error": "请求参数无效" }),
                    };
                    let _ = tx.send(WorkerMsg::HttpDone(id, result.to_string()));
                });
            })
            .map_err(|error| format!("注册 HTTP 桥接失败：{error}"))?,
        )
        .map_err(|error| format!("注册 HTTP 桥接失败：{error}"))?;

    let send_state = state.clone();
    globals
        .set(
            "__hostLxSend",
            Function::new(ctx.clone(), move |event: String, data: String| {
                let value = serde_json::from_str::<JsonValue>(&data)
                    .unwrap_or(JsonValue::String(data));
                if let Ok(mut host) = send_state.lock() {
                    host.events.insert(event, value);
                }
            })
            .map_err(|error| format!("注册事件桥接失败：{error}"))?,
        )
        .map_err(|error| format!("注册事件桥接失败：{error}"))?;

    let resolve_state = state.clone();
    globals
        .set(
            "__hostResolveInvoke",
            Function::new(ctx.clone(), move |id: u32, value: String| {
                let parsed = serde_json::from_str::<JsonValue>(&value)
                    .unwrap_or(JsonValue::String(value));
                if let Ok(mut host) = resolve_state.lock() {
                    host.invokes.insert(id, Ok(parsed));
                }
            })
            .map_err(|error| format!("注册结果桥接失败：{error}"))?,
        )
        .map_err(|error| format!("注册结果桥接失败：{error}"))?;

    let reject_state = state;
    globals
        .set(
            "__hostRejectInvoke",
            Function::new(ctx.clone(), move |id: u32, message: String| {
                if let Ok(mut host) = reject_state.lock() {
                    host.invokes.insert(id, Err(message));
                }
            })
            .map_err(|error| format!("注册结果桥接失败：{error}"))?,
        )
        .map_err(|error| format!("注册结果桥接失败：{error}"))?;

    globals
        .set(
            "__hostMd5",
            Function::new(ctx.clone(), move |value: String| -> String {
                let mut hasher = Md5::new();
                hasher.update(value.as_bytes());
                format!("{:x}", hasher.finalize())
            })
            .map_err(|error| format!("注册 MD5 工具失败：{error}"))?,
        )
        .map_err(|error| format!("注册 MD5 工具失败：{error}"))?;

    Ok(())
}

fn validate_inited(inited: &JsonValue, plugin: SourcePlugin) -> Result<(), String> {
    let sources = inited
        .get("sources")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| "音源脚本未声明可用的平台列表".to_owned())?;
    let Some(source) = sources.get(plugin.lx_source) else {
        return Err(format!(
            "音源脚本不支持平台 {}（仅提供 {}）",
            plugin.lx_source,
            sources.keys().cloned().collect::<Vec<_>>().join("、")
        ));
    };
    let actions = source
        .get("actions")
        .and_then(JsonValue::as_array)
        .map(|list| list.iter().filter_map(JsonValue::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    if !actions.iter().any(|action| *action == "musicUrl") {
        return Err(format!("音源脚本未提供 {} 的取链能力", plugin.name));
    }
    Ok(())
}

fn script_meta(script: &str) -> String {
    let mut map = Map::new();
    if let Some(start) = script.find("/*") {
        if let Some(offset) = script[start..].find("*/") {
            let comment = &script[start..start + offset];
            for line in comment.lines() {
                let trimmed = line
                    .trim_start_matches(['*', '!', ' ', '\t'])
                    .trim();
                let Some(rest) = trimmed.strip_prefix('@') else {
                    continue;
                };
                if let Some(pos) = rest.find(|ch: char| ch.is_whitespace()) {
                    let key = rest[..pos].trim();
                    let value = rest[pos..].trim();
                    if !key.is_empty() {
                        map.insert(key.to_owned(), JsonValue::String(value.to_owned()));
                    }
                }
            }
        }
    }
    for field in ["name", "description", "version", "author", "homepage"] {
        map.entry(field.to_owned())
            .or_insert_with(|| JsonValue::String(String::new()));
    }
    map.insert(
        "rawScript".to_owned(),
        JsonValue::String(script.to_owned()),
    );
    JsonValue::Object(map).to_string()
}

fn describe_js_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    if error.is_exception() {
        let caught = ctx.catch();
        if let Some(exception) = caught.as_exception() {
            if let Some(message) = exception.message() {
                return message;
            }
        }
        if let Ok(text) = caught.get::<String>() {
            return text;
        }
        return "脚本抛出异常".to_owned();
    }
    error.to_string()
}

async fn perform_http(payload: JsonValue) -> JsonValue {
    let raw_url = payload.get("url").and_then(JsonValue::as_str).unwrap_or("");
    let url = match http::validate_public_url(raw_url) {
        Ok(url) => url,
        Err(error) => return json!({ "error": error }),
    };
    let method = payload
        .get("method")
        .and_then(JsonValue::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let timeout_ms = payload
        .get("timeoutMs")
        .and_then(JsonValue::as_u64)
        .unwrap_or(10_000)
        .clamp(1_000, 30_000);

    let mut has_content_type = false;
    if let Some(headers) = payload.get("headers").and_then(JsonValue::as_object) {
        has_content_type = headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("content-type"));
    }

    let mut request = http::client()
        .request(method, url)
        .timeout(Duration::from_millis(timeout_ms));
    if let Some(headers) = payload.get("headers").and_then(JsonValue::as_object) {
        for (name, value) in headers {
            let Some(value) = value.as_str() else { continue };
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                request = request.header(name, value);
            }
        }
    }
    if let Some(body) = payload.get("body").filter(|value| !value.is_null()) {
        match body {
            JsonValue::String(text) => request = request.body(text.clone()),
            other => {
                if !has_content_type {
                    request = request.header(CONTENT_TYPE, "application/json");
                }
                request = request.body(other.to_string());
            }
        }
    }

    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            let message = if error.is_timeout() {
                "请求超时"
            } else {
                "网络请求失败"
            };
            return json!({ "error": message });
        }
    };
    let status = response.status().as_u16();
    let final_url = response.url().to_string();
    let mut headers = Map::new();
    for (name, value) in response.headers() {
        if let Ok(text) = value.to_str() {
            headers.insert(name.as_str().to_owned(), JsonValue::String(text.to_owned()));
        }
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > MAX_HTTP_BODY {
                    return json!({ "error": "响应体积过大" });
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(error) => {
                let message = if error.is_timeout() {
                    "读取响应超时"
                } else {
                    "读取响应失败"
                };
                return json!({ "error": message });
            }
        }
    }
    let body = serde_json::from_slice::<JsonValue>(&bytes)
        .unwrap_or_else(|_| JsonValue::String(String::from_utf8_lossy(&bytes).into_owned()));
    json!({
        "statusCode": status,
        "headers": headers,
        "body": body,
        "url": final_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_lx_script_and_resolves_music_url() {
        let script = r#"
const { EVENT_NAMES, on, send } = globalThis.lx;
on(EVENT_NAMES.request, async ({ action, source, info }) => {
  if (action !== 'musicUrl') throw new Error('unsupported');
  await new Promise((resolve) => setTimeout(resolve, 5));
  return 'https://example.com/' + source + '/' + info.musicInfo.id + '.mp3';
});
send(EVENT_NAMES.inited, {
  status: true,
  sources: { wy: { name: 'mock', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } },
});
"#;
        let worker = LxWorker::spawn(
            crate::music_source::netease::plugin(),
            script.to_owned(),
            Handle::current(),
        )
        .await
        .expect("worker should initialize");
        let result = worker
            .resolve(
                "musicUrl",
                "wy",
                json!({ "musicInfo": { "id": "42" }, "type": "128k" }),
            )
            .await
            .expect("mock script should resolve");
        assert_eq!(result, JsonValue::String("https://example.com/wy/42.mp3".to_owned()));
    }

    #[tokio::test]
    async fn rejects_script_without_platform() {
        let script = r#"
const { EVENT_NAMES, on, send } = globalThis.lx;
on(EVENT_NAMES.request, async () => 'https://example.com/a.mp3');
send(EVENT_NAMES.inited, {
  status: true,
  sources: { tx: { name: 'mock', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } },
});
"#;
        let error = LxWorker::spawn(
            crate::music_source::netease::plugin(),
            script.to_owned(),
            Handle::current(),
        )
        .await
        .err()
        .expect("missing wy source should fail");
        assert!(error.contains("不支持平台"), "{error}");
    }

    #[test]
    fn parses_script_header_meta() {
        let meta: JsonValue = serde_json::from_str(&script_meta(
            "/*!\n * @name 测试音源\n * @version v1.2.3\n */\nvar lx = 1;",
        ))
        .unwrap();
        assert_eq!(meta["name"], "测试音源");
        assert_eq!(meta["version"], "v1.2.3");
        assert!(meta["rawScript"].as_str().unwrap().contains("var lx"));
    }
}
