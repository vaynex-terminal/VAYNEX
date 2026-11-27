//! Where fired alerts go, besides the toast in the app: a Windows notification with sound, the
//! trader's own Telegram bot (telegram.rs), an ntfy topic (phone app, no account), a Discord
//! channel webhook and e-mail through the trader's own SMTP account (Gmail / Outlook app
//! password). No VAYNEX server: every message goes from this computer straight to the service.
//!
//! Settings and secrets live only in `alert_channels.json` of the data folder and never go into
//! the log: errors are reduced to a short reason without the URL, topic or password.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const CONFIG_FILE: &str = "alert_channels.json";
pub const NTFY_SERVER: &str = "https://ntfy.sh";
pub const NTFY_APP_URL: &str = "https://ntfy.sh/#subscribe";
pub const GMAIL_APP_PASSWORDS_URL: &str = "https://myaccount.google.com/apppasswords";
/// Discord refuses longer messages.
const DISCORD_MAX: usize = 1900;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    Desktop,
    Telegram,
    Ntfy,
    Discord,
    Email,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Windows notification with its sound (on unless turned off).
    pub desktop: bool,
    /// High-impact news reminders go to these channels too (Telegram has its own switch).
    pub news: bool,
    pub ntfy: Ntfy,
    pub discord: Discord,
    pub email: Email,
    /// The sounds of the desktop channel.
    pub sound: Sound,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            desktop: true,
            news: true,
            ntfy: Ntfy::default(),
            discord: Discord::default(),
            email: Email::default(),
            sound: Sound::default(),
        }
    }
}

/// Which sound plays with a desktop alert (ids from `alert_sound`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    /// Price alerts, alert lines and drawing alerts.
    pub alert: String,
    /// News reminders.
    pub news: String,
    /// 0–100.
    pub volume: u8,
    /// Sound files the trader imported (copies in `alert_sounds/` of the data folder).
    pub imported: Vec<crate::alert_sound::Imported>,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            alert: crate::alert_sound::DEFAULT_ALERT.to_owned(),
            news: crate::alert_sound::DEFAULT_NEWS.to_owned(),
            volume: 80,
            imported: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ntfy {
    pub on: bool,
    pub topic: String,
    /// ntfy.sh, or the trader's own ntfy server.
    pub server: String,
}

impl Default for Ntfy {
    fn default() -> Self {
        Self {
            on: false,
            topic: String::new(),
            server: NTFY_SERVER.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Discord {
    pub on: bool,
    pub webhook: String,
}

/// Mail services with known SMTP settings (checked on their help pages, Nov 2026).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    Gmail,
    Outlook,
    Yahoo,
    ICloud,
    Zoho,
    /// Any other server (company mail, hosting): the trader types host and port.
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 6] = [
        Self::Gmail,
        Self::Outlook,
        Self::Yahoo,
        Self::ICloud,
        Self::Zoho,
        Self::Custom,
    ];

    /// Server and port the provider's help page gives (None: typed by the trader).
    pub fn server(self) -> Option<(&'static str, u16)> {
        match self {
            Self::Gmail => Some(("smtp.gmail.com", 587)),
            Self::Outlook => Some(("smtp-mail.outlook.com", 587)),
            Self::Yahoo => Some(("smtp.mail.yahoo.com", 465)),
            Self::ICloud => Some(("smtp.mail.me.com", 587)),
            Self::Zoho => Some(("smtp.zoho.com", 465)),
            Self::Custom => None,
        }
    }

    /// What to type as the password, in one line.
    pub fn password_note(self) -> &'static str {
        match self {
            Self::Gmail => {
                "App password (16 letters): turn on 2-Step Verification, then myaccount.google.com/apppasswords."
            }
            Self::Outlook => {
                "Microsoft turned off password sign-in for Outlook.com / Hotmail mail apps on 16 Sep 2024 (OAuth only), so sending will most likely be refused. Use ntfy or Telegram instead."
            }
            Self::Yahoo => {
                "App password: Yahoo Account security → Generate app password (your normal password is refused)."
            }
            Self::ICloud => {
                "App-specific password (needs two-factor authentication): account.apple.com → Sign-In and Security → App-Specific Passwords. User = full @icloud.com address."
            }
            Self::Zoho => {
                "Your Zoho password, or an application-specific password when two-factor is on. Own domain on Zoho? Use Custom with smtppro.zoho.com."
            }
            Self::Custom => {
                "Ask your mail provider or IT for the SMTP server, port (587 STARTTLS or 465 SSL) and the password to use."
            }
        }
    }

    pub fn works(self) -> bool {
        self != Self::Outlook
    }
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Gmail => "Gmail",
            Self::Outlook => "Outlook / Hotmail",
            Self::Yahoo => "Yahoo Mail",
            Self::ICloud => "iCloud Mail",
            Self::Zoho => "Zoho Mail",
            Self::Custom => "Custom (company or other mail)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Email {
    pub on: bool,
    pub provider: Provider,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// Where the alerts go (the account itself when empty).
    pub to: String,
}

impl Default for Email {
    fn default() -> Self {
        Self {
            on: false,
            provider: Provider::Gmail,
            host: "smtp.gmail.com".to_owned(),
            port: 587,
            user: String::new(),
            password: String::new(),
            to: String::new(),
        }
    }
}

/// ntfy topics: letters, digits, - and _, up to 64.
pub fn valid_topic(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= 64
        && topic
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A topic nobody will guess (anyone who knows a topic can read it).
pub fn random_topic() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("vaynex-{}", &id[..16])
}

pub fn valid_webhook(url: &str) -> bool {
    let url = url.trim();
    [
        "https://discord.com/api/webhooks/",
        "https://discordapp.com/api/webhooks/",
        "https://ptb.discord.com/api/webhooks/",
        "https://canary.discord.com/api/webhooks/",
    ]
    .iter()
    .any(|prefix| url.starts_with(prefix) && url.len() > prefix.len() + 10)
}

impl Ntfy {
    pub fn ready(&self) -> bool {
        valid_topic(self.topic.trim())
    }
}

impl Discord {
    pub fn ready(&self) -> bool {
        valid_webhook(&self.webhook)
    }
}

impl Email {
    pub fn ready(&self) -> bool {
        !self.host.trim().is_empty()
            && self.port > 0
            && self.user.contains('@')
            && !self.password.is_empty()
    }

    pub fn recipient(&self) -> &str {
        if self.to.trim().is_empty() {
            self.user.trim()
        } else {
            self.to.trim()
        }
    }
}

/// What a fired alert says.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub title: String,
    pub body: String,
    /// A news reminder (its own sound), not an alert.
    pub news: bool,
}

impl Note {
    pub fn alert(title: &str, body: &str) -> Self {
        Self {
            title: title.to_owned(),
            body: body.to_owned(),
            news: false,
        }
    }
}

/// One message for one service, built from the settings (no network: tested on its own).
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    /// `sound`: an `alert_sound` id played by VAYNEX (`windows`: the notification's own sound).
    Desktop {
        title: String,
        body: String,
        sound: String,
        volume: u8,
    },
    Json {
        channel: Channel,
        url: String,
        body: serde_json::Value,
    },
    Mail {
        host: String,
        port: u16,
        user: String,
        password: String,
        to: String,
        subject: String,
        body: String,
    },
}

impl Outgoing {
    pub fn channel(&self) -> Channel {
        match self {
            Self::Desktop { .. } => Channel::Desktop,
            Self::Json { channel, .. } => *channel,
            Self::Mail { .. } => Channel::Email,
        }
    }
}

/// The messages a note becomes: every channel that is on and set up, or just `only` (a test,
/// sent whether its switch is on or not).
pub fn plan(config: &Config, note: &Note, only: Option<Channel>) -> Vec<Outgoing> {
    let wanted = |channel: Channel, on: bool| only.map_or(on, |c| c == channel);
    let mut out = Vec::new();
    if wanted(Channel::Desktop, config.desktop) {
        let sound = if note.news {
            &config.sound.news
        } else {
            &config.sound.alert
        };
        out.push(Outgoing::Desktop {
            title: note.title.clone(),
            body: note.body.clone(),
            sound: sound.clone(),
            volume: config.sound.volume,
        });
    }
    if wanted(Channel::Ntfy, config.ntfy.on) && config.ntfy.ready() {
        let server = config.ntfy.server.trim().trim_end_matches('/');
        let server = if server.starts_with("https://") || server.starts_with("http://") {
            server
        } else {
            NTFY_SERVER
        };
        out.push(Outgoing::Json {
            channel: Channel::Ntfy,
            url: server.to_owned(),
            body: serde_json::json!({
                "topic": config.ntfy.topic.trim(),
                "title": note.title,
                "message": note.body,
                "tags": ["bell"],
                "priority": 4,
            }),
        });
    }
    if wanted(Channel::Discord, config.discord.on) && config.discord.ready() {
        let mut content = format!("**{}**\n{}", note.title, note.body);
        if content.chars().count() > DISCORD_MAX {
            content = content.chars().take(DISCORD_MAX).collect();
        }
        out.push(Outgoing::Json {
            channel: Channel::Discord,
            url: config.discord.webhook.trim().to_owned(),
            body: serde_json::json!({ "content": content, "allowed_mentions": { "parse": [] } }),
        });
    }
    if wanted(Channel::Email, config.email.on) && config.email.ready() {
        let email = &config.email;
        out.push(Outgoing::Mail {
            host: email.host.trim().to_owned(),
            port: email.port,
            user: email.user.trim().to_owned(),
            password: email.password.clone(),
            to: email.recipient().to_owned(),
            subject: format!("VAYNEX: {}", note.title),
            body: format!("{}\n\n-- sent by VAYNEX from your computer", note.body),
        });
    }
    out
}

/// Sends one message; the real one goes over the network, tests record instead.
pub trait Transport: Send {
    fn send(&self, message: &Outgoing) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Sending,
    Done(String),
    Error(String),
}

enum Job {
    Deliver(Vec<Outgoing>, bool),
}

struct Shared {
    config: Config,
    status: HashMap<Channel, Status>,
}

fn shared() -> &'static Mutex<Shared> {
    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        let config = if cfg!(test) {
            Config::default()
        } else {
            std::fs::read_to_string(data::data_path(Some(CONFIG_FILE)))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        };
        Mutex::new(Shared {
            config,
            status: HashMap::new(),
        })
    })
}

pub fn config() -> Config {
    shared()
        .lock()
        .map(|s| s.config.clone())
        .unwrap_or_default()
}

/// Change the settings (saved at once to the data folder).
pub fn update(change: impl FnOnce(&mut Config)) {
    if let Ok(mut s) = shared().lock() {
        change(&mut s.config);
        if cfg!(test) {
            return;
        }
        if let Ok(text) = serde_json::to_string_pretty(&s.config)
            && let Err(err) = std::fs::write(data::data_path(Some(CONFIG_FILE)), text)
        {
            log::warn!("alert channels: could not save the settings: {err}");
        }
    }
}

pub fn status(channel: Channel) -> Status {
    shared()
        .lock()
        .ok()
        .and_then(|s| s.status.get(&channel).cloned())
        .unwrap_or(Status::Idle)
}

fn set_status(channel: Channel, status: Status) {
    if let Ok(mut s) = shared().lock() {
        s.status.insert(channel, status);
    }
}

fn worker() -> &'static Mutex<Sender<Job>> {
    static WORKER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("vaynex-alert-channels".into())
            .spawn(move || match NetTransport::new() {
                Some(transport) => run(rx, &transport),
                None => log::warn!("alert channels: could not start the network runtime"),
            });
        Mutex::new(tx)
    })
}

fn submit(messages: Vec<Outgoing>, test: bool) {
    if messages.is_empty() {
        return;
    }
    if let Ok(tx) = worker().lock() {
        let _ = tx.send(Job::Deliver(messages, test));
    }
}

/// Send each message, noting how it went (a failure never stops the other channels).
fn deliver(transport: &dyn Transport, messages: &[Outgoing], test: bool) {
    for message in messages {
        let channel = message.channel();
        match transport.send(message) {
            Ok(()) => {
                if test {
                    set_status(channel, Status::Done("Test sent".to_owned()));
                } else if matches!(status(channel), Status::Error(_)) {
                    set_status(channel, Status::Idle);
                }
            }
            Err(err) => {
                log::warn!("alert channels: {channel:?}: {err}");
                set_status(channel, Status::Error(err));
            }
        }
    }
}

fn run(rx: Receiver<Job>, transport: &dyn Transport) {
    for Job::Deliver(messages, test) in rx {
        deliver(transport, &messages, test);
    }
}

/// A fired price / drawing alert: every channel that is on (Telegram when its alerts are on).
pub fn alert(title: &str, body: &str) {
    crate::telegram::drawing_alert(&format!("{title}\n{body}"));
    submit(plan(&config(), &Note::alert(title, body), None), false);
}

/// A news reminder: Telegram when its news switch is on, the others when "news" is on.
pub fn news(title: &str, body: &str) {
    crate::telegram::news_reminder(&format!("{title}\n{body}"));
    let config = config();
    if config.news {
        submit(
            plan(
                &config,
                &Note {
                    news: true,
                    ..Note::alert(title, body)
                },
                None,
            ),
            false,
        );
    }
}

/// Whether anything wants news reminders (so the calendar is checked at all).
pub fn wants_news() -> bool {
    let config = config();
    let tg = crate::telegram::config();
    (tg.connected() && tg.news)
        || (config.news && !plan(&config, &Note::alert("", ""), None).is_empty())
}

/// "Send test" of one channel, whether its switch is on or not.
pub fn send_test(channel: Channel) {
    let note = Note::alert(
        "VAYNEX test alert",
        "✅ This channel works. Price alerts, alert lines and news reminders will arrive here.",
    );
    let messages = plan(&config(), &note, Some(channel));
    if messages.is_empty() {
        set_status(
            channel,
            Status::Error("fill in the settings first".to_owned()),
        );
        return;
    }
    set_status(channel, Status::Sending);
    submit(messages, true);
}

// ---- the network side --------------------------------------------------------------------

struct NetTransport {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl NetTransport {
    fn new() -> Option<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("VAYNEX/", env!("CARGO_PKG_VERSION")))
            .build()
            .ok()?;
        Some(Self { runtime, client })
    }
}

/// Network errors without the URL (it can hold the webhook or the topic).
fn clean(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "the service did not answer (timeout)".to_owned()
    } else if err.is_connect() {
        "no connection to the service".to_owned()
    } else {
        "network error".to_owned()
    }
}

impl Transport for NetTransport {
    fn send(&self, message: &Outgoing) -> Result<(), String> {
        match message {
            Outgoing::Desktop {
                title,
                body,
                sound,
                volume,
            } => {
                crate::alert_sound::play(sound, *volume);
                desktop_notification(title, body, sound == crate::alert_sound::WINDOWS)
            }
            Outgoing::Json { channel, url, body } => {
                let response = self
                    .runtime
                    .block_on(self.client.post(url).json(body).send())
                    .map_err(|e| clean(&e))?;
                let code = response.status();
                if code.is_success() {
                    return Ok(());
                }
                Err(match (channel, code.as_u16()) {
                    (Channel::Discord, 401 | 404) => {
                        "Discord does not know this webhook: copy it again".to_owned()
                    }
                    (Channel::Ntfy, 429) => "ntfy: too many messages, try again later".to_owned(),
                    (Channel::Ntfy, 401 | 403) => {
                        "ntfy: this topic is protected on the server".to_owned()
                    }
                    (_, 429) => "too many messages, try again later".to_owned(),
                    (_, status) => format!("the service refused the message (HTTP {status})"),
                })
            }
            Outgoing::Mail {
                host,
                port,
                user,
                password,
                to,
                subject,
                body,
            } => send_mail(host, *port, user, password, to, subject, body),
        }
    }
}

fn send_mail(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<(), String> {
    use lettre::message::header::ContentType;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport as _};

    let from = user
        .parse()
        .map_err(|_| "the sender address is not valid".to_owned())?;
    let to = to
        .parse()
        .map_err(|_| "the \"to\" address is not valid".to_owned())?;
    let email = Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_owned())
        .map_err(|_| "could not build the e-mail".to_owned())?;
    // 465: TLS from the start; anything else (587): STARTTLS
    let builder = if port == 465 {
        SmtpTransport::relay(host)
    } else {
        SmtpTransport::starttls_relay(host)
    }
    .map_err(|_| "the SMTP server name is not valid".to_owned())?;
    let mailer = builder
        .port(port)
        .credentials(Credentials::new(user.to_owned(), password.to_owned()))
        .timeout(Some(Duration::from_secs(20)))
        .build();
    mailer.send(&email).map(|_| ()).map_err(|err| {
        let code = err
            .status()
            .and_then(|code| code.to_string().parse::<u16>().ok());
        let kind = if err.is_timeout() {
            SmtpFailure::Timeout
        } else if err.is_tls() {
            SmtpFailure::Tls
        } else if err.is_response() || code.is_some() {
            SmtpFailure::Refused
        } else {
            SmtpFailure::Connect
        };
        explain_smtp(kind, code, &err.to_string(), &[password, user])
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SmtpFailure {
    Timeout,
    Tls,
    Connect,
    Refused,
}

/// The mail server's answer in plain English, with its own words (secrets cut out) after it.
fn explain_smtp(
    kind: SmtpFailure,
    code: Option<u16>,
    server_text: &str,
    secrets: &[&str],
) -> String {
    let lower = server_text.to_ascii_lowercase();
    let reason = match (kind, code) {
        (SmtpFailure::Timeout, _) => "the mail server did not answer: check the server name and port, or a firewall".to_owned(),
        (SmtpFailure::Tls, _) => "the secure connection failed: use port 587 (STARTTLS) or 465 (SSL)".to_owned(),
        (SmtpFailure::Connect, _) => "could not reach the mail server: check the server name and the port".to_owned(),
        (_, Some(535 | 534)) if lower.contains("basic") || lower.contains("oauth") => {
            "this account only allows OAuth sign-in, which VAYNEX cannot use: use ntfy or Telegram instead".to_owned()
        }
        (_, Some(535 | 534 | 454)) => "wrong user or password: use an app password, not your normal password".to_owned(),
        (_, Some(530)) => "the server wants a sign-in first: check the user and app password".to_owned(),
        (_, Some(550 | 551 | 553)) => "the server refused the address: send from your own account's address and check \"Send to\"".to_owned(),
        (_, Some(552 | 554)) => "the server refused the message (sending limit or spam check)".to_owned(),
        (_, Some(421 | 450 | 451 | 452)) => "the mail server is busy: try again in a few minutes".to_owned(),
        _ => "the mail server refused".to_owned(),
    };
    let mut detail: String = server_text
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(140)
        .collect();
    for secret in secrets.iter().filter(|s| s.len() >= 4) {
        detail = detail.replace(secret, "***");
    }
    let detail = detail.trim();
    if detail.is_empty() {
        reason
    } else {
        format!("{reason} (server said: {detail})")
    }
}

/// The notifications' sender as Windows shows it: an AppUserModelID registered for the user
/// (HKCU, no admin rights) with VAYNEX's name and icon. Without one Windows names them
/// "Windows PowerShell".
#[cfg(windows)]
const APP_ID: &str = "VAYNEX.Terminal";

#[cfg(windows)]
fn ensure_app_id() {
    use std::os::windows::process::CommandExt;
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let icon = data::data_path(Some("vaynex-notify.ico"));
        if !icon.exists() {
            let _ = std::fs::write(&icon, include_bytes!("../assets/app-icon/vaynex.ico"));
        }
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{APP_ID}");
        for (name, value) in [
            ("DisplayName", "VAYNEX".to_owned()),
            ("IconUri", icon.display().to_string()),
        ] {
            let _ = std::process::Command::new("reg")
                .args([
                    "add",
                    &key,
                    "/v",
                    name,
                    "/t",
                    "REG_EXPAND_SZ",
                    "/d",
                    &value,
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    });
}

/// Test hook (VAYNEX_DEBUG_NOTIFY): one desktop notification, to check the name Windows shows.
pub fn debug_desktop_test() {
    let result = desktop_notification(
        "VAYNEX test",
        "Desktop notifications show the VAYNEX name.",
        false,
    );
    log::info!("debug notify: {result:?}");
}

#[cfg(windows)]
fn desktop_notification(title: &str, body: &str, windows_sound: bool) -> Result<(), String> {
    ensure_app_id();
    let mut notification = notify_rust::Notification::new();
    notification
        .appname("VAYNEX")
        .app_id(APP_ID)
        .summary(title)
        .body(body);
    // VAYNEX plays its own sound; the notification stays silent then
    if windows_sound {
        notification.sound_name("Default");
    }
    notification.show().map(|_| ()).map_err(|_| {
        "Windows did not show the notification (check Focus assist / notification settings)"
            .to_owned()
    })
}

#[cfg(not(windows))]
fn desktop_notification(title: &str, body: &str, _windows_sound: bool) -> Result<(), String> {
    notify_rust::Notification::new()
        .appname("VAYNEX")
        .summary(title)
        .body(body)
        .show()
        .map(|_| ())
        .map_err(|_| "the desktop did not show the notification".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records what would have been sent; fails the channels it is told to.
    struct Recorder {
        sent: Mutex<RefCell<Vec<Outgoing>>>,
        failing: Vec<Channel>,
    }

    impl Transport for Recorder {
        fn send(&self, message: &Outgoing) -> Result<(), String> {
            if self.failing.contains(&message.channel()) {
                return Err("refused".to_owned());
            }
            self.sent.lock().unwrap().borrow_mut().push(message.clone());
            Ok(())
        }
    }

    fn note() -> Note {
        Note::alert("XAUUSD crossed up through alert at 3546.95", "Last 3547.10")
    }

    fn all_set_up() -> Config {
        Config {
            desktop: true,
            news: true,
            ntfy: Ntfy {
                on: true,
                topic: "vaynex-0123456789abcdef".to_owned(),
                server: NTFY_SERVER.to_owned(),
            },
            discord: Discord {
                on: true,
                webhook: "https://discord.com/api/webhooks/123/abcdefghijk".to_owned(),
            },
            email: Email {
                on: true,
                host: "smtp.gmail.com".to_owned(),
                port: 587,
                provider: Provider::Gmail,
                user: "trader@example.com".to_owned(),
                password: "app-password".to_owned(),
                to: String::new(),
            },
            sound: Sound::default(),
        }
    }

    #[test]
    fn default_is_desktop_only() {
        let plan = plan(&Config::default(), &note(), None);
        assert_eq!(plan.len(), 1);
        assert!(matches!(&plan[0], Outgoing::Desktop { sound, .. } if sound == "chime"));
        let news = super::plan(
            &Config::default(),
            &Note {
                news: true,
                ..note()
            },
            None,
        );
        assert!(
            matches!(&news[0], Outgoing::Desktop { sound, .. } if sound == "ding"),
            "news has its own sound"
        );
    }

    #[test]
    fn every_channel_that_is_on_gets_the_alert() {
        let plan = plan(&all_set_up(), &note(), None);
        let channels: Vec<_> = plan.iter().map(Outgoing::channel).collect();
        assert_eq!(
            channels,
            [
                Channel::Desktop,
                Channel::Ntfy,
                Channel::Discord,
                Channel::Email
            ]
        );
        let Outgoing::Json { url, body, .. } = &plan[1] else {
            panic!()
        };
        assert_eq!(url, "https://ntfy.sh");
        assert_eq!(body["topic"], "vaynex-0123456789abcdef");
        assert_eq!(body["message"], "Last 3547.10");
        let Outgoing::Json { url, body, .. } = &plan[2] else {
            panic!()
        };
        assert!(url.starts_with("https://discord.com/api/webhooks/"));
        assert!(body["content"].as_str().unwrap().contains("3546.95"));
        let Outgoing::Mail {
            to, subject, port, ..
        } = &plan[3]
        else {
            panic!()
        };
        assert_eq!(to, "trader@example.com", "no \"to\": the account itself");
        assert_eq!(*port, 587);
        assert!(subject.starts_with("VAYNEX: "));
    }

    #[test]
    fn switched_off_or_half_set_up_channels_are_skipped() {
        let mut config = all_set_up();
        config.desktop = false;
        config.ntfy.topic = "has spaces/and slash".to_owned();
        config.discord.webhook = "https://example.com/hook".to_owned();
        config.email.on = false;
        assert!(plan(&config, &note(), None).is_empty());
    }

    #[test]
    fn a_test_goes_to_that_channel_only_even_when_off() {
        let mut config = all_set_up();
        config.discord.on = false;
        let plan = plan(&config, &note(), Some(Channel::Discord));
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].channel(), Channel::Discord);
    }

    #[test]
    fn one_failing_channel_does_not_stop_the_others() {
        let recorder = Recorder {
            sent: Mutex::new(RefCell::new(Vec::new())),
            failing: vec![Channel::Ntfy],
        };
        let messages = plan(&all_set_up(), &note(), None);
        deliver(&recorder, &messages, false);
        let sent = recorder.sent.lock().unwrap().borrow().len();
        assert_eq!(sent, 3);
        assert_eq!(status(Channel::Ntfy), Status::Error("refused".to_owned()));
    }

    #[test]
    fn topics_and_webhooks() {
        let topic = random_topic();
        assert!(valid_topic(&topic) && topic.len() >= 20, "{topic}");
        assert_ne!(random_topic(), random_topic());
        assert!(!valid_topic(""));
        assert!(!valid_topic("a b"));
        assert!(valid_webhook(
            "https://discord.com/api/webhooks/1234567/token_abc"
        ));
        assert!(!valid_webhook(
            "http://discord.com/api/webhooks/1234567/token_abc"
        ));
    }

    #[test]
    fn smtp_errors_in_plain_english() {
        let wrong = explain_smtp(
            SmtpFailure::Refused,
            Some(535),
            "535 5.7.8 Username and Password not accepted",
            &["hunter22"],
        );
        assert!(
            wrong.starts_with("wrong user or password: use an app password"),
            "{wrong}"
        );
        assert!(wrong.contains("Username and Password not accepted"));
        let oauth = explain_smtp(
            SmtpFailure::Refused,
            Some(535),
            "535 5.7.139 Authentication unsuccessful, basic authentication is disabled",
            &[],
        );
        assert!(oauth.contains("OAuth"), "{oauth}");
        let leaked = explain_smtp(
            SmtpFailure::Refused,
            Some(535),
            "535 bad password hunter22 for trader@example.com",
            &["hunter22", "trader@example.com"],
        );
        assert!(
            !leaked.contains("hunter22") && !leaked.contains("trader@example.com"),
            "{leaked}"
        );
        assert!(explain_smtp(SmtpFailure::Connect, None, "", &[]).starts_with("could not reach"));
        assert!(explain_smtp(SmtpFailure::Tls, None, "", &[]).contains("587"));
    }

    #[test]
    fn providers_fill_in_the_server() {
        assert_eq!(Provider::Gmail.server(), Some(("smtp.gmail.com", 587)));
        assert_eq!(Provider::ICloud.server(), Some(("smtp.mail.me.com", 587)));
        assert!(Provider::Custom.server().is_none());
        assert!(!Provider::Outlook.works());
    }

    #[test]
    fn long_discord_messages_are_cut() {
        let mut config = all_set_up();
        config.desktop = false;
        let long = Note::alert("t", &"x".repeat(5000));
        let plan = plan(&config, &long, Some(Channel::Discord));
        let Outgoing::Json { body, .. } = &plan[0] else {
            panic!()
        };
        assert!(body["content"].as_str().unwrap().chars().count() <= DISCORD_MAX);
    }
}
