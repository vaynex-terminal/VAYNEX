//! Alerts to the trader's own Telegram, through a bot the trader makes with @BotFather: no
//! VAYNEX server in between, the messages go from this computer to Telegram and only to the one
//! chat that pressed Start on the bot. The bot token stays in this computer's data folder
//! (telegram.json) and never goes into the log.
//!
//! Setup in the alert dialog: 1. make a bot with @BotFather and paste its token (checked with
//! getMe), 2. press Start in the bot (the chat is picked up from getUpdates), 3. test message.

use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CONFIG_FILE: &str = "telegram.json";
pub const BOTFATHER_URL: &str = "https://t.me/BotFather";
/// How long "Connect" waits for the Start press in the bot.
const CONNECT_WAIT: Duration = Duration::from_secs(180);
/// Minutes before a high-impact release the reminder goes out.
pub const NEWS_LEAD_MIN: i64 = 15;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    token: String,
    pub bot_username: String,
    pub chat_id: Option<i64>,
    pub chat_name: String,
    /// Price alerts go to Telegram too.
    pub alerts: bool,
    /// A reminder before high-impact news of the calendar's chart currencies (USD by default).
    pub news: bool,
}

impl Config {
    pub fn has_token(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn connected(&self) -> bool {
        self.has_token() && self.chat_id.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    WaitingForStart,
    Sending,
    Done(String),
    Error(String),
}

enum Job {
    SetToken(String),
    Connect,
    Send(String),
}

struct Shared {
    config: Config,
    status: Status,
    /// News already reminded (release time, title).
    reminded: Vec<(i64, String)>,
}

fn shared() -> &'static Mutex<Shared> {
    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        let config = std::fs::read_to_string(data::data_path(Some(CONFIG_FILE)))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Mutex::new(Shared {
            config,
            status: Status::Idle,
            reminded: Vec::new(),
        })
    })
}

fn save(config: &Config) {
    if let Ok(text) = serde_json::to_string_pretty(config)
        && let Err(err) = std::fs::write(data::data_path(Some(CONFIG_FILE)), text)
    {
        log::warn!("telegram: could not save the settings: {err}");
    }
}

pub fn config() -> Config {
    shared()
        .lock()
        .map(|s| s.config.clone())
        .unwrap_or_default()
}

pub fn status() -> Status {
    shared()
        .lock()
        .map(|s| s.status.clone())
        .unwrap_or(Status::Idle)
}

fn set_status(status: Status) {
    if let Ok(mut s) = shared().lock() {
        s.status = status;
    }
}

fn update_config(change: impl FnOnce(&mut Config)) {
    if let Ok(mut s) = shared().lock() {
        change(&mut s.config);
        save(&s.config);
    }
}

pub fn set_alerts(on: bool) {
    update_config(|c| c.alerts = on);
}

pub fn set_news(on: bool) {
    update_config(|c| c.news = on);
}

/// Forget the bot and the chat.
pub fn disconnect() {
    update_config(|c| *c = Config::default());
    set_status(Status::Idle);
}

fn worker() -> &'static Mutex<Sender<Job>> {
    static WORKER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("vaynex-telegram".into())
            .spawn(move || run(rx));
        Mutex::new(tx)
    })
}

fn submit(job: Job) {
    if let Ok(tx) = worker().lock() {
        let _ = tx.send(job);
    }
}

pub fn set_token(token: String) {
    set_status(Status::Checking);
    submit(Job::SetToken(token));
}

pub fn connect() {
    set_status(Status::WaitingForStart);
    submit(Job::Connect);
}

pub fn send_test() {
    set_status(Status::Sending);
    submit(Job::Send(
        "✅ VAYNEX is connected. Price alerts and news reminders will arrive here.".to_owned(),
    ));
}

/// A fired alert (alert line or drawing crossed, rectangle entered, channel left, price alert).
pub fn drawing_alert(text: &str) {
    let config = config();
    if config.connected() && config.alerts {
        submit(Job::Send(text.to_owned()));
    }
}

/// A news reminder (when the trader turned Telegram news on).
pub fn news_reminder(text: &str) {
    let config = config();
    if config.connected() && config.news {
        submit(Job::Send(text.to_owned()));
    }
}

/// Reminders before the high-impact releases the chart marks (called on the UI tick), to
/// every alert channel that wants them.
pub fn check_news(timezone: data::UserTimezone) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if let Ok(mut last) = LAST.lock() {
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
            return;
        }
        *last = Some(Instant::now());
    }
    if !crate::alert_channels::wants_news() {
        return;
    }
    let now = exchange::clock::now_ms() as i64;
    let lead = NEWS_LEAD_MIN * 60_000;
    let due: Vec<data::calendar::Event> = data::calendar::chart_events()
        .into_iter()
        .filter(|e| !e.all_day && e.time_ms > now && e.time_ms - now <= lead)
        .collect();
    let Ok(mut s) = shared().lock() else {
        return;
    };
    let mut due_now = Vec::new();
    s.reminded.retain(|(time, _)| *time > now - 86_400_000);
    for event in due {
        let key = (event.time_ms, event.title.clone());
        if s.reminded.contains(&key) {
            continue;
        }
        s.reminded.push(key);
        let at = timezone
            .format_with_kind(
                event.time_ms,
                data::config::timezone::TimeLabelKind::Custom("%H:%M"),
            )
            .unwrap_or_default();
        let title = format!(
            "📅 {} {} at {at} (in {} min)",
            event.country,
            event.title,
            (event.time_ms - now + 59_999) / 60_000
        );
        let body = if !event.forecast.is_empty() || !event.previous.is_empty() {
            format!(
                "Forecast {}  ·  Previous {}",
                event.forecast, event.previous
            )
        } else {
            "High-impact release".to_owned()
        };
        due_now.push((title, body));
    }
    drop(s);
    for (title, body) in due_now {
        crate::alert_channels::news(&title, &body);
    }
}

// ---- the worker thread -------------------------------------------------------------------

#[derive(Deserialize)]
struct Reply<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct Bot {
    username: String,
}

#[derive(Deserialize)]
struct Update {
    update_id: i64,
    message: Option<IncomingMessage>,
}

#[derive(Deserialize)]
struct IncomingMessage {
    chat: Chat,
    date: i64,
}

#[derive(Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    first_name: Option<String>,
    username: Option<String>,
}

fn api(token: &str, method: &str) -> String {
    format!("https://api.telegram.org/bot{token}/{method}")
}

/// Errors never carry the URL (it holds the token).
fn clean(err: reqwest::Error) -> String {
    if err.is_timeout() {
        "Telegram did not answer (timeout)".to_owned()
    } else if err.is_connect() {
        "no connection to Telegram".to_owned()
    } else {
        "network error".to_owned()
    }
}

async fn call<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    token: &str,
    method: &str,
    body: serde_json::Value,
) -> Result<T, String> {
    let response = client
        .post(api(token, method))
        .json(&body)
        .send()
        .await
        .map_err(|e| clean(e.without_url()))?;
    let reply: Reply<T> = response.json().await.map_err(|e| clean(e.without_url()))?;
    match (reply.ok, reply.result) {
        (true, Some(result)) => Ok(result),
        _ => Err(match reply.description.as_deref() {
            Some(d) if d.contains("Unauthorized") || d.contains("Not Found") => {
                "Telegram does not know this token: copy it again from @BotFather".to_owned()
            }
            Some(d) if d.contains("chat not found") || d.contains("blocked") => {
                "the bot cannot write to you: press Start in the bot again".to_owned()
            }
            Some(d) => d.to_owned(),
            None => "Telegram refused the request".to_owned(),
        }),
    }
}

fn run(rx: Receiver<Job>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        set_status(Status::Error(
            "could not start the network runtime".to_owned(),
        ));
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(40))
        .build()
    else {
        return;
    };
    for job in rx {
        match job {
            Job::SetToken(token) => {
                let token = token.trim().to_owned();
                let shape_ok = token.split_once(':').is_some_and(|(id, key)| {
                    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && key.len() >= 20
                });
                if !shape_ok {
                    set_status(Status::Error(
                        "that is not a bot token: it looks like 123456789:AA... (copy the whole line from @BotFather)".to_owned(),
                    ));
                    continue;
                }
                match runtime.block_on(call::<Bot>(&client, &token, "getMe", serde_json::json!({})))
                {
                    Ok(bot) => {
                        update_config(|c| {
                            c.token = token;
                            c.bot_username = bot.username.clone();
                            c.chat_id = None;
                            c.chat_name.clear();
                            c.alerts = true;
                            c.news = true;
                        });
                        set_status(Status::Done(format!("Bot @{} found", bot.username)));
                    }
                    Err(err) => set_status(Status::Error(err)),
                }
            }
            Job::Connect => {
                let token = shared()
                    .lock()
                    .map(|s| s.config.token.clone())
                    .unwrap_or_default();
                if token.is_empty() {
                    set_status(Status::Error("paste the bot token first".to_owned()));
                    continue;
                }
                let since = (exchange::clock::now_ms() / 1000) as i64 - 600;
                let started = Instant::now();
                let mut offset = 0i64;
                let mut found = None;
                let mut failure = None;
                while started.elapsed() < CONNECT_WAIT && found.is_none() {
                    let body = serde_json::json!({ "offset": offset, "timeout": 20, "allowed_updates": ["message"] });
                    match runtime.block_on(call::<Vec<Update>>(&client, &token, "getUpdates", body))
                    {
                        Ok(updates) => {
                            for update in updates {
                                offset = offset.max(update.update_id + 1);
                                if let Some(message) = update.message
                                    && message.chat.kind == "private"
                                    && message.date >= since
                                {
                                    found = Some(message.chat);
                                }
                            }
                        }
                        Err(err) => {
                            failure = Some(err);
                            break;
                        }
                    }
                }
                // mark the updates read so they are not picked up again
                if offset > 0 {
                    let _ = runtime.block_on(call::<Vec<Update>>(
                        &client,
                        &token,
                        "getUpdates",
                        serde_json::json!({ "offset": offset, "timeout": 0 }),
                    ));
                }
                match (found, failure) {
                    (Some(chat), _) => {
                        let name = chat.first_name.or(chat.username).unwrap_or_else(|| "you".to_owned());
                        update_config(|c| {
                            c.chat_id = Some(chat.id);
                            c.chat_name = name.clone();
                        });
                        let _ = runtime.block_on(call::<serde_json::Value>(
                            &client,
                            &token,
                            "sendMessage",
                            serde_json::json!({ "chat_id": chat.id, "text": format!("👋 Hi {name}, VAYNEX alerts will come to this chat.") }),
                        ));
                        set_status(Status::Done(format!("Connected to {name}")));
                    }
                    (None, Some(err)) => set_status(Status::Error(err)),
                    (None, None) => set_status(Status::Error(
                        "no Start seen: open the bot, press Start (or send any message) and try again".to_owned(),
                    )),
                }
            }
            Job::Send(text) => {
                let config = config();
                let Some(chat_id) = config.chat_id.filter(|_| config.has_token()) else {
                    continue;
                };
                let body = serde_json::json!({ "chat_id": chat_id, "text": text, "disable_web_page_preview": true });
                match runtime.block_on(call::<serde_json::Value>(
                    &client,
                    &config.token,
                    "sendMessage",
                    body,
                )) {
                    Ok(_) => {
                        if status() == Status::Sending {
                            set_status(Status::Done("Test message sent".to_owned()));
                        }
                    }
                    Err(err) => {
                        log::warn!("telegram: {err}");
                        set_status(Status::Error(err));
                    }
                }
            }
        }
    }
}
