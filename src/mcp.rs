//! MCP 규격을 stdio로 주고받는 중계 역할. 실제 동작과 승인은 상주 중인 앱이 한다.
//!
//! 2026-07-28 규격은 요청마다 버전을 함께 보내고, 그 전의 규격은 `initialize`로 한 번 정한다.
//! AI 프로그램마다 바뀌는 때가 달라 둘 다 받는다.

use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use windows::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        Threading::CREATE_NO_WINDOW,
    },
};

use crate::{
    ai::{self, Call, Reply},
    pipe,
    store::Store,
};

const LATEST: &str = "2026-07-28";
/// `initialize`를 쓰는 규격.
const OLDER: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";
const INSTRUCTIONS: &str = "사용자의 Windows PC에 있는 앱 실행기다. 등록된 앱, 폴더, 사이트만 다룬다. \
    먼저 list_items로 id를 확인한다. 일부 요청은 사용자에게 승인을 받으므로 1분쯤 걸릴 수 있다. \
    사용자가 거부한 요청은 되풀이하지 않는다.";

pub const OFF: &str =
    "AI 제어가 꺼져 있습니다. 사용자가 Hossam App Manager의 설정 > AI 제어에서 켜야 합니다.";

/// 상주 중인 앱이 켜지기를 기다리는 시간.
const STARTING: Duration = Duration::from_secs(20);
const ANSWER_LIMIT: usize = 4 << 20;

/// AI 프로그램이 stdin을 닫을 때까지 돌아오지 않는다.
pub fn run(store: &Store, exe: &Path) -> Result<()> {
    keep_handles();
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_nanos());
    let session = format!("{}-{now}", std::process::id());
    // 여러 요청이 한꺼번에 와도 앱은 한 번만 켠다.
    let starting = Mutex::new(());
    let call = |mut call: Call, stop: &AtomicBool| {
        call.session = session.clone();
        forward(store, exe, &starting, &call, stop)
            .unwrap_or_else(|error| Some(Reply::bad(format!("{error:#}"))))
    };
    serve(io::stdin().lock(), io::stdout(), &call)
}

/// 앱을 켤 때 AI 프로그램과의 연결이 그 앱에 넘어가지 않게 한다. 넘어가면 연결이 끝나지 않는다.
fn keep_handles() {
    for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: 이 프로세스의 핸들이다. 없으면 실패만 한다.
        unsafe {
            if let Ok(handle) = GetStdHandle(kind) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}

/// 상주 중인 앱에 요청을 보내고 답을 기다린다. 취소했으면 `None`.
fn forward(
    store: &Store,
    exe: &Path,
    starting: &Mutex<()>,
    call: &Call,
    stop: &AtomicBool,
) -> Result<Option<Reply>> {
    let config = store.load_config()?.unwrap_or_default();
    if !config.settings.ai.enabled {
        return Ok(Some(Reply::bad(OFF)));
    }
    let name = pipe::name(store.base());
    let pipe = match pipe::connect(&name, exe)? {
        Some(pipe) => pipe,
        None => {
            let _only = starting.lock().unwrap_or_else(|error| error.into_inner());
            start(&name, exe, stop)?
        }
    };
    pipe::write_line(&pipe, &serde_json::to_string(call)?)?;
    let keep = || !stop.load(Ordering::Relaxed);
    match pipe::read_line(&pipe, ANSWER_LIMIT, keep)? {
        Some(answer) => Ok(Some(serde_json::from_str(&answer)?)),
        None if stop.load(Ordering::Relaxed) => Ok(None),
        None => bail!("Hossam App Manager가 답하기 전에 종료되었습니다."),
    }
}

fn start(name: &str, exe: &Path, stop: &AtomicBool) -> Result<std::fs::File> {
    if let Some(pipe) = pipe::connect(name, exe)? {
        return Ok(pipe);
    }
    // AI가 켠 것이라 함께 실행하기로 한 앱까지 켜지는 않는다.
    Command::new(exe)
        .args(["--tray", "--no-auto-run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .context("Hossam App Manager를 켜지 못했습니다")?;
    let begin = Instant::now();
    while begin.elapsed() < STARTING && !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
        if let Some(pipe) = pipe::connect(name, exe)? {
            return Ok(pipe);
        }
    }
    bail!(
        "Hossam App Manager에 연결하지 못했습니다. 다른 폴더에 있는 Hossam App Manager가 켜져 \
         있으면 먼저 종료해야 합니다."
    )
}

// ── 규격 ───────────────────────────────────────────────

/// 요청마다 스레드를 하나씩 써서 승인을 기다리는 동안에도 다른 요청을 받는다.
fn serve(
    input: impl BufRead,
    output: impl Write + Send,
    call: &(impl Fn(Call, &AtomicBool) -> Option<Reply> + Sync),
) -> Result<()> {
    let output = Mutex::new(output);
    let send = |message: Value| {
        let mut output = output.lock().unwrap_or_else(|error| error.into_inner());
        // AI 프로그램이 이미 끝났으면 보낼 곳이 없다. 곧 stdin도 닫힌다.
        let _ = writeln!(output, "{message}").and_then(|()| output.flush());
    };
    let running: Mutex<HashMap<String, Arc<AtomicBool>>> = Mutex::default();
    let lock = || running.lock().unwrap_or_else(|error| error.into_inner());
    // `initialize`를 보낸 AI 프로그램의 이름.
    let mut older: Option<String> = None;

    thread::scope(|scope| {
        for line in input.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                send(failure(&Value::Null, -32700, "JSON이 아닙니다.", None));
                continue;
            };
            let Some(method) = message["method"].as_str() else {
                // 답이 온 것이면 무시한다. 이 서버는 요청을 보내지 않는다.
                if message.get("result").is_none() && message.get("error").is_none() {
                    send(failure(&Value::Null, -32600, "요청이 아닙니다.", None));
                }
                continue;
            };
            let params = &message["params"];
            let Some(id) = message.get("id") else {
                if method == "notifications/cancelled"
                    && let Some(stop) = lock().get(&params["requestId"].to_string())
                {
                    stop.store(true, Ordering::Relaxed);
                }
                continue;
            };
            let client = match greet(method, params, &mut older) {
                Ok(client) => client,
                Err((code, text, data)) => {
                    send(failure(id, code, &text, data));
                    continue;
                }
            };
            if method != "tools/call" {
                send(match answer(method, params, older.is_none()) {
                    Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    None => failure(id, -32601, &format!("없는 기능입니다: {method}"), None),
                });
                continue;
            }
            let tool = params["name"].as_str().unwrap_or_default();
            let tools = ai::tools();
            let mut names = tools.as_array().into_iter().flatten();
            if !names.any(|known| known["name"] == tool) {
                let text = format!("없는 도구입니다: {tool}");
                send(failure(id, -32602, &text, None));
                continue;
            }
            let request = Call {
                client,
                session: String::new(),
                tool: tool.into(),
                arguments: params["arguments"].clone(),
            };
            let stop = Arc::new(AtomicBool::new(false));
            lock().insert(id.to_string(), stop.clone());
            let (id, modern) = (id.clone(), older.is_none());
            let (send, lock) = (&send, &lock);
            scope.spawn(move || {
                let reply = call(request, &stop);
                lock().remove(&id.to_string());
                let Some(reply) = reply else {
                    return;
                };
                let mut result = json!({
                    "content": [{"type": "text", "text": reply.text}],
                    "isError": !reply.ok,
                });
                if modern {
                    result["resultType"] = "complete".into();
                }
                send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            });
        }
        // AI 프로그램이 끝났다. 승인을 기다리던 요청도 거둔다.
        for stop in lock().values() {
            stop.store(true, Ordering::Relaxed);
        }
    });
    Ok(())
}

fn failure(id: &Value, code: i32, text: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": text});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

/// 어느 규격으로 말하는지 확인하고 AI 프로그램의 이름을 돌려준다.
fn greet(
    method: &str,
    params: &Value,
    older: &mut Option<String>,
) -> Result<String, (i32, String, Option<Value>)> {
    let name = |info: &Value| ai::client_name(info["name"].as_str().unwrap_or_default());
    if method == "initialize" {
        let client = name(&params["clientInfo"]);
        *older = Some(client.clone());
        return Ok(client);
    }
    if let Some(client) = older {
        return Ok(client.clone());
    }
    let meta = &params["_meta"];
    let Some(version) = meta[VERSION_KEY].as_str() else {
        let text = format!("_meta에 {VERSION_KEY}가 없습니다.");
        return Err((-32602, text, None));
    };
    if version != LATEST {
        let data = json!({"supported": [LATEST], "requested": version});
        return Err((-32022, "지원하지 않는 규격입니다.".into(), Some(data)));
    }
    if !meta[CAPABILITIES_KEY].is_object() {
        let text = format!("_meta에 {CAPABILITIES_KEY}가 없습니다.");
        return Err((-32602, text, None));
    }
    Ok(name(&meta[CLIENT_KEY]))
}

fn answer(method: &str, params: &Value, modern: bool) -> Option<Value> {
    let server = json!({
        "name": "hossam-app-manager",
        "title": "Hossam App Manager",
        "version": env!("CARGO_PKG_VERSION"),
    });
    Some(match method {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str().unwrap_or_default();
            let version = OLDER.iter().find(|version| **version == wanted);
            json!({
                "protocolVersion": version.unwrap_or(&OLDER[0]),
                "capabilities": {"tools": {}},
                "serverInfo": server,
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "server/discover" if modern => json!({
            "resultType": "complete",
            "supportedVersions": [LATEST],
            "capabilities": {"tools": {}},
            "instructions": INSTRUCTIONS,
            "_meta": {SERVER_KEY: server},
            "ttlMs": 3_600_000,
            "cacheScope": "public",
        }),
        "tools/list" if modern => json!({
            "resultType": "complete",
            "tools": ai::tools(),
            "ttlMs": 3_600_000,
            "cacheScope": "public",
        }),
        "tools/list" => json!({"tools": ai::tools()}),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 줄마다 하나씩 보내고 돌아온 답을 id로 찾는다.
    fn talk(
        lines: &[Value],
        call: impl Fn(Call, &AtomicBool) -> Option<Reply> + Sync,
    ) -> HashMap<String, Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output, &call).unwrap();
        let text = String::from_utf8(output).unwrap();
        let list = text
            .lines()
            .map(|x| serde_json::from_str::<Value>(x).unwrap());
        list.map(|x| (x["id"].to_string(), x)).collect()
    }

    fn echo(call: Call, _: &AtomicBool) -> Option<Reply> {
        Some(Reply::good(format!("{} {}", call.client, call.tool)))
    }

    fn modern(id: usize, method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({
            VERSION_KEY: LATEST,
            CAPABILITIES_KEY: {},
            CLIENT_KEY: {"name": "claude-code", "version": "1"},
        });
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    #[test]
    fn 새_규격으로_답한다() {
        let mut wrong = modern(5, "tools/list", json!({}));
        wrong["params"]["_meta"][VERSION_KEY] = "2030-01-01".into();
        let found = talk(
            &[
                modern(1, "server/discover", json!({})),
                modern(2, "tools/list", json!({})),
                modern(3, "tools/call", json!({"name": "list_items"})),
                modern(4, "tools/call", json!({"name": "format_disk"})),
                wrong,
                json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
                modern(7, "prompts/list", json!({})),
            ],
            echo,
        );
        assert_eq!(found["1"]["result"]["supportedVersions"], json!([LATEST]));
        assert_eq!(found["2"]["result"]["resultType"], "complete");
        assert_eq!(found["2"]["result"]["tools"].as_array().unwrap().len(), 10);
        let text = &found["3"]["result"]["content"][0]["text"];
        assert_eq!(text, "Claude Code list_items");
        assert_eq!(found["4"]["error"]["code"], -32602);
        assert_eq!(found["5"]["error"]["code"], -32022);
        assert_eq!(found["6"]["error"]["code"], -32602);
        assert_eq!(found["7"]["error"]["code"], -32601);
    }

    #[test]
    fn 예전_규격으로도_답한다() {
        let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "codex-mcp-client", "version": "1"}});
        let found = talk(
            &[
                json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": hello}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
                json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": {"name": "open_item", "arguments": {"id": "a"}}}),
            ],
            echo,
        );
        assert_eq!(found["\"a\""]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(found["1"]["result"], json!({}));
        assert!(found["2"]["result"].get("resultType").is_none());
        let text = &found["3"]["result"]["content"][0]["text"];
        assert_eq!(text, "Codex open_item");
        assert_eq!(found.len(), 4, "알림에는 답하지 않는다");
    }

    #[test]
    fn 취소한_요청과_끊긴_연결에는_답하지_않는다() {
        let wait = |_: Call, stop: &AtomicBool| {
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(5));
            }
            None
        };
        let cancel = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": 1}});
        let call = |id| modern(id, "tools/call", json!({"name": "close_app"}));
        let found = talk(&[call(1), cancel, call(2)], wait);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn 꺼져_있으면_앱을_켜지_않고_알린다() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let call = Call {
            client: String::new(),
            session: String::new(),
            tool: "list_items".into(),
            arguments: Value::Null,
        };
        let missing = dir.path().join("없음.exe");
        let (starting, stop) = (Mutex::new(()), AtomicBool::new(false));
        let reply = forward(&store, &missing, &starting, &call, &stop);
        assert_eq!(reply.unwrap(), Some(Reply::bad(OFF)));
    }
}
