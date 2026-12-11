//! Telegram Bot API ustidan yupqa qatlam: faqat bot ishlatadigan metodlar.

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Debug)]
pub enum ApiError {
    /// Bot chatdan chiqarilgan yoki foydalanuvchi botni bloklagan.
    Forbidden,
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Forbidden => write!(f, "forbidden"),
            ApiError::Other(s) => write!(f, "{s}"),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Deserialize)]
struct Envelope<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Message>,
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Deserialize)]
pub struct Message {
    pub message_id: i64,
    pub from: Option<User>,
    pub chat: ChatInfo,
    pub text: Option<String>,
    pub reply_to_message: Option<Box<Message>>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct User {
    pub id: i64,
    pub first_name: String,
    pub last_name: Option<String>,
    pub username: Option<String>,
}

impl User {
    pub fn display_name(&self) -> String {
        match &self.last_name {
            Some(last) if !last.is_empty() => format!("{} {}", self.first_name, last),
            _ if !self.first_name.is_empty() => self.first_name.clone(),
            _ => self.username.clone().unwrap_or_else(|| self.id.to_string()),
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct ChatInfo {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: Option<String>,
}

impl ChatInfo {
    pub fn is_private(&self) -> bool {
        self.kind == "private"
    }
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    pub message: Option<Message>,
    pub data: Option<String>,
}

#[derive(Deserialize)]
struct ChatMember {
    status: String,
}

pub struct Api {
    agent: ureq::Agent,
    base: String,
}

impl Api {
    pub fn new(token: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(40))
            .try_proxy_from_env(true)
            .build();
        let host = std::env::var("TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".into());
        Api { agent, base: format!("{}/bot{token}/", host.trim_end_matches('/')) }
    }

    fn call<T: DeserializeOwned>(&self, method: &str, body: Value) -> ApiResult<T> {
        let resp = self.agent.post(&format!("{}{}", self.base, method)).send_json(body);
        let env: Envelope<T> = match resp {
            Ok(r) => r.into_json().map_err(|e| ApiError::Other(e.to_string()))?,
            Err(ureq::Error::Status(403, _)) => return Err(ApiError::Forbidden),
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                return Err(ApiError::Other(format!("{method}: HTTP {code}: {text}")));
            }
            Err(e) => return Err(ApiError::Other(format!("{method}: {e}"))),
        };
        if !env.ok {
            return Err(ApiError::Other(env.description.unwrap_or_default()));
        }
        env.result.ok_or_else(|| ApiError::Other(format!("{method}: bo'sh javob")))
    }

    pub fn get_me(&self) -> ApiResult<User> {
        self.call("getMe", json!({}))
    }

    pub fn get_updates(&self, offset: i64, timeout: u32) -> ApiResult<Vec<Update>> {
        self.call(
            "getUpdates",
            json!({
                "offset": offset,
                "timeout": timeout,
                "allowed_updates": ["message", "callback_query"],
            }),
        )
    }

    pub fn send(&self, chat_id: i64, text: &str, reply_to: Option<i64>, markup: Option<Value>) -> ApiResult<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": true},
        });
        if let Some(id) = reply_to {
            body["reply_parameters"] = json!({"message_id": id, "allow_sending_without_reply": true});
        }
        if let Some(m) = markup {
            body["reply_markup"] = m;
        }
        self.call::<Value>("sendMessage", body).map(|_| ())
    }

    pub fn edit(&self, chat_id: i64, message_id: i64, text: &str, markup: Option<Value>) -> ApiResult<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": true},
        });
        if let Some(m) = markup {
            body["reply_markup"] = m;
        }
        match self.call::<Value>("editMessageText", body) {
            // Matn o'zgarmagan bo'lsa Telegram xato qaytaradi — bu xato emas.
            Err(ApiError::Other(e)) if e.contains("not modified") => Ok(()),
            r => r.map(|_| ()),
        }
    }

    pub fn set_commands(&self, commands: &[(&str, &str)]) -> ApiResult<()> {
        let list: Vec<Value> = commands.iter().map(|(c, d)| json!({"command": c, "description": d})).collect();
        self.call::<bool>("setMyCommands", json!({"commands": list})).map(|_| ())
    }

    pub fn answer_callback(&self, id: &str, text: Option<&str>, alert: bool) -> ApiResult<()> {
        let mut body = json!({"callback_query_id": id, "show_alert": alert});
        if let Some(t) = text {
            body["text"] = json!(t);
        }
        self.call::<bool>("answerCallbackQuery", body).map(|_| ())
    }

    pub fn member_status(&self, chat_id: i64, user_id: i64) -> ApiResult<String> {
        self.call::<ChatMember>("getChatMember", json!({"chat_id": chat_id, "user_id": user_id}))
            .map(|m| m.status)
    }
}
