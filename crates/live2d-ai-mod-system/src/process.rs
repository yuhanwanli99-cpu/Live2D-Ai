//! 协议 2 的无窗口入口。业务仍由独立仓的 ModFactory 和 ModRuntime 实现。

use std::io::{self, BufRead, Write};
use std::time::Duration;

use live2d_ai_mod_protocol::{
    CallRequest, CallResponse, ErrorReport, Hello, LaunchContext, ProtocolError, ReadyReport,
    Welcome, WindowInfo, capability, method,
};
use serde_json::{Value, json};

use crate::{
    ModActionSender, ModError, ModEventSender, ModFactory, ModLogger, ModRegistrar, ModServices,
    ModSessionPrompts, ModSettingsSpec, SaySender, SessionPromptSink, SubscriptionId,
    topics::ModEventTopic,
};

struct Host {
    context: LaunchContext,
    client: reqwest::blocking::Client,
}

impl Host {
    fn connect() -> Result<Self, String> {
        let context = LaunchContext::from_env()?;
        let (host, port) = context.host_and_port()?;
        if host != "127.0.0.1" || port == 0 {
            return Err("进程控制只支持宿主回环地址".into());
        }
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { context, client })
    }

    fn post(&self, action: &str, value: Value) -> Result<Value, String> {
        let timeout = if action == "call" && value["method"] == method::TEXT_GENERATE {
            value["params"]["timeout_ms"]
                .as_u64()
                .map_or(Duration::from_secs(7), |ms| {
                    Duration::from_millis(ms.clamp(100, 30_000) + 1_000)
                })
        } else {
            Duration::from_secs(4)
        };
        self.client
            .post(format!(
                "{}/api/v1/mod-runtime/{action}",
                self.context.host_url
            ))
            .bearer_auth(&self.context.token)
            .header("Content-Type", "application/json")
            .timeout(timeout)
            .body(value.to_string())
            .send()
            .and_then(|reply| reply.error_for_status())
            .and_then(|reply| reply.text())
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
    }

    fn call(&self, method: &str, params: Value) -> Option<Value> {
        let reply = self
            .post("call", json!({"id":1,"method":method,"params":params}))
            .ok()?;
        (reply["ok"] == true).then(|| reply["result"].clone())
    }
}

/// 使用宿主管理的文本服务，结果只含正文或脱敏失败原因。
pub fn generate_text(text: &str) -> Result<String, String> {
    generate_text_with_params(json!({"text":text}))
}

/// 复用宿主当前的模型和密钥，按独立的系统指令处理文本。
pub fn generate_text_with_system(
    system: &str,
    text: &str,
    timeout_ms: u64,
) -> Result<String, String> {
    generate_text_with_params(json!({"system":system,"text":text,"timeout_ms":timeout_ms}))
}

fn generate_text_with_params(params: Value) -> Result<String, String> {
    let host = Host::connect()?;
    let reply = host.post(
        "call",
        json!({"id":1,"method":method::TEXT_GENERATE,"params":params}),
    )?;
    match reply["result"]["text"].as_str() {
        Some(text) if reply["ok"] == true => Ok(text.to_owned()),
        _ => Err(reply["error"]["message"]
            .as_str()
            .unwrap_or("宿主文本服务不可用")
            .to_owned()),
    }
}

struct ProcessPrompts(std::sync::Arc<Host>);

impl SessionPromptSink for ProcessPrompts {
    fn get(&self, session: &str) -> Option<String> {
        self.0
            .call(
                method::SESSION_PROMPT,
                json!({"op":"get","session":session}),
            )?
            .as_str()
            .map(str::to_owned)
    }
    fn set(&self, session: &str, prompt: &str) {
        let _ = self.0.call(
            method::SESSION_PROMPT,
            json!({"op":"set","session":session,"text":prompt}),
        );
    }
    fn clear(&self, session: &str) -> bool {
        self.0.call(
            method::SESSION_PROMPT,
            json!({"op":"clear","session":session}),
        ) == Some(Value::Bool(true))
    }
    fn clear_all(&self) {
        let _ = self.0.call(method::SESSION_PROMPT, json!({"op":"reset"}));
    }
    fn clear_owned(&self, _: &str, session: &str) -> bool {
        self.clear(session)
    }
    fn clear_owner(&self, _: &str) {
        self.clear_all();
    }
    fn sessions(&self) -> Vec<String> {
        self.0
            .call(method::SESSION_PROMPT, json!({"op":"sessions"}))
            .and_then(|result| serde_json::from_value(result).ok())
            .unwrap_or_default()
    }
    fn active(&self) -> Option<String> {
        self.0
            .call(method::SESSION_PROMPT, json!({"op":"active"}))?
            .as_str()
            .map(str::to_owned)
    }
    fn set_active(&self, _: Option<&str>) {}
}

#[derive(Default)]
struct Registrar {
    spec: Option<ModSettingsSpec>,
    topics: Vec<(SubscriptionId, ModEventTopic)>,
    next: u64,
}

impl ModRegistrar for Registrar {
    fn register_settings(&mut self, spec: ModSettingsSpec) -> Result<(), ModError> {
        self.spec = Some(spec);
        Ok(())
    }

    fn subscribe(&mut self, topic: ModEventTopic) -> Result<SubscriptionId, ModError> {
        self.next += 1;
        let id = SubscriptionId(self.next);
        self.topics.push((id, topic));
        Ok(id)
    }

    fn unsubscribe(&mut self, id: SubscriptionId) -> Result<(), ModError> {
        self.topics.retain(|(item, _)| *item != id);
        Ok(())
    }
}

pub fn run(factory: &dyn ModFactory) -> Result<(), String> {
    if std::env::args_os().nth(1).as_deref() == Some("--describe".as_ref()) {
        println!("{}", json!(factory.settings_spec()));
        return Ok(());
    }
    let host = std::sync::Arc::new(Host::connect()?);
    let context = &host.context;
    if factory.descriptor().id != context.mod_id {
        return Err("清单 ID 和工厂 ID 不一致".into());
    }
    println!("{}", live2d_ai_mod_protocol::STDIO_CONTROL_READY);
    println!("READY");
    let caps = vec![
        capability::OWN_CONFIG.to_string(),
        capability::SESSION_SAY.to_string(),
    ];
    let welcome: Welcome = serde_json::from_value(host.post(
        "hello",
        json!(Hello {
            protocol: context.protocol.clone(),
            mod_id: context.mod_id.clone(),
            mod_version: context.mod_version.clone(),
            capabilities: caps.clone(),
            last_event_seq: 0,
            last_epoch: 0,
            window: None,
        }),
    )?)
    .map_err(|e| e.to_string())?;
    let say = host.clone();
    let mut services = ModServices::new(
        ModActionSender::new(|_| false),
        SaySender::new(move |text| {
            say.call(method::SESSION_SAY, json!({"text":text}))
                .is_some()
        }),
        ModEventSender::new(|_, _| false),
        ModLogger::new(|level, text| eprintln!("{level} {text}")),
    )
    .with_session_prompts(ModSessionPrompts::new(ProcessPrompts(host.clone())));
    if let Some(path) = std::env::var_os("LIVE2D_MOD_DATA_DIR") {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).map_err(|e| format!("创建功能包数据目录失败：{e}"))?;
        services = services.with_config_path(path.join("live2d-ai.toml").to_string_lossy());
    }

    let mut registrar = Registrar {
        spec: factory.settings_spec(),
        ..Registrar::default()
    };
    let start = factory
        .create(services, welcome.config)
        .and_then(|mut runtime| {
            if let Err(error) = runtime.start(&mut registrar) {
                let _ = runtime.shutdown();
                return Err(error);
            }
            Ok(runtime)
        });
    let mut runtime = match start {
        Ok(runtime) => runtime,
        Err(error) => {
            let message = error.to_string();
            let _ = host.post(
                "error",
                json!(ErrorReport {
                    code: "start_failed".into(),
                    message: message.clone(),
                    retryable: true
                }),
            );
            return Err(message);
        }
    };

    let result = (|| {
        host.post(
            "ready",
            json!(ReadyReport {
                window: WindowInfo::default(),
                capabilities: caps
            }),
        )?;
        for line in io::stdin().lock().lines() {
            let line = line.map_err(|e| e.to_string())?;
            let request: CallRequest = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            let result = match request.method.as_str() {
                "state" => Ok(runtime.state_json().unwrap_or(Value::Null)),
                "schema" => Ok(json!(registrar.spec)),
                "subscriptions" => Ok(json!(
                    registrar
                        .topics
                        .iter()
                        .map(|(_, topic)| topic.as_str())
                        .collect::<Vec<_>>()
                )),
                "event" => match ModEventTopic::ALL
                    .iter()
                    .find(|topic| Some(topic.as_str()) == request.params["topic"].as_str())
                {
                    Some(topic)
                        if registrar
                            .topics
                            .iter()
                            .any(|(_, subscribed)| subscribed == topic) =>
                    {
                        runtime
                            .on_scoped_event(
                                *topic,
                                request.params["payload"].as_str().unwrap_or_default(),
                                request.params["session"].as_str(),
                            )
                            .map(|()| Value::Null)
                    }
                    _ => Ok(Value::Null),
                },
                "command" => match request.params["command"].as_str() {
                    Some(command) => runtime.command(command, &request.params["args"]),
                    None => Err(ModError::Other("缺少命令名".into())),
                },
                "shutdown" => {
                    let result = runtime.shutdown().map(|()| Value::Null);
                    send(request.id, result)?;
                    return Ok(true);
                }
                _ => Err(ModError::UnsupportedCommand {
                    command: request.method,
                }),
            };
            send(request.id, result)?;
        }
        Ok(false)
    })();
    if !matches!(result, Ok(true)) {
        let _ = runtime.shutdown();
    }
    result.map(|_| ())
}

fn send(id: u64, result: Result<Value, ModError>) -> Result<(), String> {
    let reply = match result {
        Ok(result) => CallResponse {
            id,
            ok: true,
            result,
            error: None,
        },
        Err(error) => {
            let code = if matches!(&error, ModError::UnsupportedCommand { .. }) {
                "unsupported_command"
            } else {
                "command_failed"
            };
            CallResponse {
                id,
                ok: false,
                result: Value::Null,
                error: Some(ProtocolError::new(code, error.to_string())),
            }
        }
    };
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{}{}",
        live2d_ai_mod_protocol::STDIO_REPLY_PREFIX,
        json!(reply)
    )
    .and_then(|()| out.flush())
    .map_err(|e| e.to_string())
}
