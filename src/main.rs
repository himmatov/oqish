//! Kunlik o'qish rejasini kuzatuvchi Telegram bot.
//!
//! Har kuni belgilangan vaqtda a'zolardan bugun necha sahifa o'qiganini so'raydi,
//! javob bermaguncha bir necha soatda qayta eslatadi, har kimning qayerga
//! kelganini eslab qoladi va qancha qolganini aytadi.

mod db;
mod tg;

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};
use db::{Chat, Db, Member};
use serde_json::{json, Value};
use std::time::Instant;
use tg::{Api, ApiError, CallbackQuery, ChatInfo, Message, User};

/// Bitta sahifa soni uchun ruxsat etilgan eng katta qiymat.
const MAX_PAGES: i64 = 100_000;

const HELP: &str = "📚 <b>Kunlik o'qish kuzatuvchisi</b>

Har kuni belgilangan vaqtda bugun necha sahifa o'qiganingizni so'rayman. Javob bermaguncha bir necha soatda qayta eslataman. Qayerga kelganingizni eslab qolaman va qancha qolganini aytib turaman.

<b>Sozlash</b> (guruhda — faqat adminlar):
/kitob 300 — kitob necha sahifa
/sozlash — rejani tugma bilan tanlash
/reja kun 30 — 30 kunda tugatish
/reja sahifa 10 — kuniga 10 sahifa
/vaqt 20:00 — eslatma vaqti
/takror 2 — javob bo'lmasa har 2 soatda qayta so'rash (0 — so'ramaslik)
/tugash 23 — shu soatdan keyin bugunga so'ramaslik
/zona +5 — vaqt zonasi (UTC dan farq)

<b>Hisobot:</b>
/qoshil — ro'yxatga qo'shilish
/oqidim 10 — bugun 10 sahifa o'qidim
/sahifa 120 — hozir 120-sahifadaman (to'g'rilash)
/men — mening holatim
/holat — umumiy holat
/qaytadan — kitob tugagach yangidan boshlash
/chiq — ro'yxatdan chiqish

Eslatmadagi tugmani bosish yoki eslatmaga javob qilib son yozish ham kifoya.";

// ------------------------------------------------------------------ yordamchilar

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn mention(id: i64, name: &str) -> String {
    format!("<a href=\"tg://user?id={id}\">{}</a>", esc(name))
}

fn offset(chat: &Chat) -> FixedOffset {
    FixedOffset::east_opt((chat.utc_offset_min * 60) as i32).unwrap_or(FixedOffset::east_opt(0).unwrap())
}

fn now_in(chat: &Chat) -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&offset(chat))
}

fn progress_bar(m: &Member, total: i64) -> String {
    let width = 10;
    let filled = if total > 0 { ((m.current_page * width + total / 2) / total).clamp(0, width) } else { 0 };
    "▰".repeat(filled as usize) + &"▱".repeat((width - filled) as usize)
}

fn pace_text(m: &Member, chat: &Chat, today: NaiveDate) -> String {
    let target = chat.daily_target();
    if target == 0 {
        return String::new();
    }
    let diff = m.current_page - m.expected_page(today, target, chat.total_pages);
    match diff {
        0 => "✅ aynan rejada".into(),
        d if d > 0 => format!("✅ rejada ({d} sahifa oldinda)"),
        d => format!("⚠️ rejadan {} sahifa ortda", -d),
    }
}

fn parse_offset(s: &str) -> Option<i64> {
    let (sign, rest) = match s.as_bytes().first()? {
        b'-' => (-1, &s[1..]),
        b'+' => (1, &s[1..]),
        _ => (1, s),
    };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?),
        None => (rest.parse::<i64>().ok()?, 0),
    };
    (h <= 14 && m < 60).then_some(sign * (h * 60 + m))
}

fn format_offset(min: i64) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    let a = min.abs();
    if a % 60 == 0 { format!("UTC{sign}{}", a / 60) } else { format!("UTC{sign}{}:{:02}", a / 60, a % 60) }
}

fn parse_time(s: &str) -> Option<String> {
    let s = s.replace('.', ":");
    let t = NaiveTime::parse_from_str(&s, "%H:%M").ok()?;
    Some(t.format("%H:%M").to_string())
}

/// Shu daqiqada eslatma yuborish kerakmi? `Some(true)` — bugungi birinchi eslatma,
/// `Some(false)` — takroriy eslatma, `None` — hozir emas.
pub fn reminder_due(chat: &Chat, now: DateTime<FixedOffset>) -> Option<bool> {
    let t = NaiveTime::parse_from_str(&chat.remind_time, "%H:%M").ok()?;
    let start = now.date_naive().and_time(t).and_local_timezone(*now.offset()).single()?;
    let hour = chrono::Timelike::hour(&now) as i64;
    let until = if chat.until_hour > chrono::Timelike::hour(&t) as i64 { chat.until_hour } else { 24 };
    if now < start || hour >= until {
        return None;
    }
    let last = chat.last_remind_at.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok());
    match last {
        Some(l) if l >= start => {
            (chat.repeat_hours > 0 && now - l >= Duration::hours(chat.repeat_hours)).then_some(false)
        }
        _ => Some(true),
    }
}

fn reminder_keyboard(target: i64) -> Value {
    let mut opts = vec![0, 1, 2, 5, 10, 20];
    if target > 0 && !opts.contains(&target) {
        opts.push(target);
        opts.sort();
    }
    let btn = |n: &i64| json!({"text": n.to_string(), "callback_data": format!("r:{n}")});
    let small: Vec<Value> = opts.iter().filter(|n| **n <= 5).map(btn).collect();
    let big: Vec<Value> = opts.iter().filter(|n| **n > 5).map(btn).collect();
    json!({"inline_keyboard": [small, big, [{"text": "✍️ Boshqa son", "callback_data": "r:other"}]]})
}

// ------------------------------------------------------------------ bot

type R = Result<(), String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Javob qaytariladigan joy.
struct Ctx<'a> {
    chat: &'a ChatInfo,
    reply_to: Option<i64>,
}

struct Bot {
    api: Api,
    db: Db,
    me: i64,
}

impl Bot {
    fn reply(&self, cx: &Ctx, text: &str) -> R {
        self.api.send(cx.chat.id, text, cx.reply_to, None).map_err(err)
    }

    fn reply_markup(&self, cx: &Ctx, text: &str, markup: Value) -> R {
        self.api.send(cx.chat.id, text, cx.reply_to, Some(markup)).map_err(err)
    }

    fn chat(&self, cx: &Ctx) -> Result<Chat, String> {
        self.db.chat(cx.chat.id, cx.chat.title.as_deref()).map_err(err)
    }

    fn is_admin(&self, chat: &ChatInfo, user: i64) -> bool {
        chat.is_private()
            || matches!(self.api.member_status(chat.id, user).as_deref(), Ok("administrator" | "creator"))
    }

    fn require_admin(&self, cx: &Ctx, user: i64) -> Result<bool, String> {
        if self.is_admin(cx.chat, user) {
            return Ok(true);
        }
        self.reply(cx, "Bu sozlamani faqat guruh adminlari o'zgartira oladi.")?;
        Ok(false)
    }

    // ---------- kirish nuqtalari

    fn handle(&self, u: tg::Update) {
        let res = if let Some(m) = u.message {
            self.on_message(&m)
        } else if let Some(q) = u.callback_query {
            self.on_callback(&q)
        } else {
            Ok(())
        };
        if let Err(e) = res {
            eprintln!("xato: {e}");
        }
    }

    fn on_message(&self, m: &Message) -> R {
        let (Some(text), Some(from)) = (m.text.as_deref(), m.from.as_ref()) else { return Ok(()) };
        let cx = Ctx { chat: &m.chat, reply_to: Some(m.message_id) };
        let text = text.trim();

        if let Some(cmd_line) = text.strip_prefix('/') {
            let mut parts = cmd_line.split_whitespace();
            let cmd = parts.next().unwrap_or("").split('@').next().unwrap_or("").to_lowercase();
            let args: Vec<&str> = parts.collect();
            return self.on_command(&cx, from, &cmd, &args);
        }

        // Faqat son: shaxsiy chatda doim, guruhda faqat botga javob sifatida.
        if text.len() <= 6 && !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            let to_bot = m.reply_to_message.as_ref().and_then(|r| r.from.as_ref()).map(|u| u.id) == Some(self.me);
            if m.chat.is_private() || to_bot {
                return self.record(&cx, from, text.parse().unwrap_or(0));
            }
        }
        Ok(())
    }

    fn on_command(&self, cx: &Ctx, from: &User, cmd: &str, args: &[&str]) -> R {
        let arg_num = |i: usize| args.get(i).and_then(|s| s.parse::<i64>().ok());
        match cmd {
            "start" | "help" | "yordam" => {
                let chat = self.chat(cx)?;
                let mut text = HELP.to_string();
                if !chat.has_plan() {
                    text.push_str("\n\n👉 Boshlash uchun: /kitob (sahifalar soni), keyin /sozlash.");
                }
                self.reply(cx, &text)
            }
            "kitob" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match arg_num(0) {
                    Some(n) if (1..=MAX_PAGES).contains(&n) => {
                        self.db.set_chat(cx.chat.id, "total_pages", &n).map_err(err)?;
                        let chat = self.chat(cx)?;
                        let next = if chat.has_plan() { String::new() } else { "\nEndi rejani tanlang: /sozlash".into() };
                        self.reply(cx, &format!("✅ Kitob hajmi: {n} sahifa.{next}"))
                    }
                    _ => self.reply(cx, "Masalan: /kitob 300 — kitob 300 sahifa"),
                }
            }
            "sozlash" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                let chat = self.chat(cx)?;
                let kb = json!({"inline_keyboard": [
                    [{"text": "30 kunda tugatish", "callback_data": "plan:kun:30"}],
                    [{"text": "60 kunda tugatish", "callback_data": "plan:kun:60"}],
                    [{"text": "Kuniga 1 sahifa", "callback_data": "plan:sahifa:1"},
                     {"text": "Kuniga 2 sahifa", "callback_data": "plan:sahifa:2"}],
                    [{"text": "Kuniga 5 sahifa", "callback_data": "plan:sahifa:5"},
                     {"text": "Kuniga 10 sahifa", "callback_data": "plan:sahifa:10"}],
                ]});
                let text = format!(
                    "{}\n\nRejani tanlang yoki yozing: <code>/reja kun 40</code>, <code>/reja sahifa 3</code>",
                    settings_text(&chat)
                );
                self.reply_markup(cx, &text, kb)
            }
            "reja" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match (args.first().copied(), arg_num(1)) {
                    (Some(mode @ ("kun" | "sahifa")), Some(v)) => {
                        let text = self.set_plan(cx.chat.id, mode, v)?;
                        self.reply(cx, &text)
                    }
                    _ => self.reply(cx, "Masalan:\n/reja kun 30 — 30 kunda tugatish\n/reja sahifa 5 — kuniga 5 sahifa"),
                }
            }
            "vaqt" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match args.first().and_then(|s| parse_time(s)) {
                    Some(t) => {
                        self.db.set_chat(cx.chat.id, "remind_time", &t).map_err(err)?;
                        self.db.set_chat(cx.chat.id, "last_remind_at", &Option::<String>::None).map_err(err)?;
                        self.reply(cx, &format!("✅ Endi har kuni {t} da so'rayman."))
                    }
                    None => self.reply(cx, "Masalan: /vaqt 20:00"),
                }
            }
            "takror" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match arg_num(0) {
                    Some(h) if (0..=12).contains(&h) => {
                        self.db.set_chat(cx.chat.id, "repeat_hours", &h).map_err(err)?;
                        let t = if h > 0 {
                            format!("✅ Javob bo'lmasa har {h} soatda qayta so'rayman.")
                        } else {
                            "✅ Kuniga bir marta so'rayman.".into()
                        };
                        self.reply(cx, &t)
                    }
                    _ => self.reply(cx, "Masalan: /takror 2 (0 dan 12 gacha; 0 — qayta so'ramaslik)"),
                }
            }
            "tugash" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match arg_num(0) {
                    Some(h) if (1..=24).contains(&h) => {
                        self.db.set_chat(cx.chat.id, "until_hour", &h).map_err(err)?;
                        self.reply(cx, &format!("✅ Soat {h}:00 dan keyin bugunga so'ramayman."))
                    }
                    _ => self.reply(cx, "Masalan: /tugash 23"),
                }
            }
            "zona" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match args.first().and_then(|s| parse_offset(s)) {
                    Some(min) => {
                        self.db.set_chat(cx.chat.id, "utc_offset_min", &min).map_err(err)?;
                        self.reply(cx, &format!("✅ Vaqt zonasi: {}", format_offset(min)))
                    }
                    None => self.reply(cx, "Masalan: /zona +5"),
                }
            }
            "qoshil" => {
                let chat = self.chat(cx)?;
                let (m, new) =
                    self.db.join(chat.id, from.id, &from.display_name(), now_in(&chat).date_naive()).map_err(err)?;
                if new {
                    self.reply(
                        cx,
                        &format!(
                            "✅ {}, ro'yxatga qo'shildingiz.\nOldin boshlagan bo'lsangiz, qayerdaligingizni yozing: /sahifa 40",
                            esc(&m.name)
                        ),
                    )
                } else {
                    self.reply(cx, &format!("Siz allaqachon ro'yxatdasiz. Hozir {}-sahifadasiz.", m.current_page))
                }
            }
            "chiq" => {
                let left = self.db.leave(cx.chat.id, from.id).map_err(err)?;
                self.reply(cx, if left { "Ro'yxatdan chiqdingiz. Qaytish uchun /qoshil." } else { "Siz ro'yxatda emassiz." })
            }
            "oqidim" => match arg_num(0) {
                Some(n) if (0..=MAX_PAGES).contains(&n) => self.record(cx, from, n),
                _ => self.reply(cx, "Masalan: /oqidim 3"),
            },
            "sahifa" => {
                let chat = self.chat(cx)?;
                if chat.total_pages <= 0 {
                    return self.reply(cx, "Avval kitob hajmini kiriting: /kitob 300");
                }
                match arg_num(0) {
                    Some(p) if (0..=chat.total_pages).contains(&p) => {
                        let now = now_in(&chat);
                        let today = now.date_naive();
                        self.db.join(chat.id, from.id, &from.display_name(), today).map_err(err)?;
                        self.db.set_page(chat.id, from.id, p).map_err(err)?;
                        self.db.add_report(chat.id, from.id, today, 0, &now.to_rfc3339(), chat.total_pages).map_err(err)?;
                        self.reply(cx, &format!("✅ Belgilandi: {p}-sahifa. Qoldi {} sahifa.", chat.total_pages - p))
                    }
                    _ => self.reply(cx, &format!("Masalan: /sahifa 120 (0 dan {} gacha)", chat.total_pages)),
                }
            }
            "men" => self.cmd_me(cx, from),
            "holat" => self.cmd_status(cx),
            "qaytadan" => self.restart(cx, from),
            _ => Ok(()),
        }
    }

    fn on_callback(&self, q: &CallbackQuery) -> R {
        let (Some(msg), Some(data)) = (q.message.as_ref(), q.data.as_deref()) else {
            return self.api.answer_callback(&q.id, None, false).map_err(err);
        };
        let cx = Ctx { chat: &msg.chat, reply_to: Some(msg.message_id) };

        if let Some(rest) = data.strip_prefix("plan:") {
            if !self.is_admin(&msg.chat, q.from.id) {
                return self.api.answer_callback(&q.id, Some("Faqat adminlar uchun"), true).map_err(err);
            }
            self.api.answer_callback(&q.id, None, false).map_err(err)?;
            self.chat(&cx)?;
            let (mode, v) = rest.split_once(':').unwrap_or(("", ""));
            let text = self.set_plan(msg.chat.id, mode, v.parse().unwrap_or(0))?;
            return self.api.edit(msg.chat.id, msg.message_id, &text).map_err(err);
        }
        if data == "r:other" {
            self.api.answer_callback(&q.id, None, false).map_err(err)?;
            let text = format!(
                "{}, necha sahifa o'qidingiz? Shu xabarga javob qilib sonni yozing.",
                mention(q.from.id, &q.from.display_name())
            );
            let fr = json!({"force_reply": true, "selective": true, "input_field_placeholder": "masalan: 3"});
            return self.reply_markup(&cx, &text, fr);
        }
        if let Some(n) = data.strip_prefix("r:").and_then(|s| s.parse::<i64>().ok()) {
            self.api.answer_callback(&q.id, Some(&format!("{n} sahifa qabul qilindi")), false).map_err(err)?;
            return self.record(&cx, &q.from, n);
        }
        if data == "restart" {
            self.api.answer_callback(&q.id, None, false).map_err(err)?;
            return self.restart(&cx, &q.from);
        }
        self.api.answer_callback(&q.id, None, false).map_err(err)
    }

    // ---------- amallar

    fn set_plan(&self, chat_id: i64, mode: &str, v: i64) -> Result<String, String> {
        let chat = self.db.chat(chat_id, None).map_err(err)?;
        if chat.total_pages <= 0 {
            return Ok("Avval kitob necha sahifaligini kiriting: /kitob 300".into());
        }
        let ok = match mode {
            "kun" => (1..=3650).contains(&v),
            "sahifa" => (1..=chat.total_pages).contains(&v),
            _ => false,
        };
        if !ok {
            return Ok(format!("Noto'g'ri qiymat. Kunlar 1–3650, sahifalar 1–{} oralig'ida bo'lsin.", chat.total_pages));
        }
        self.db.set_plan(chat_id, mode, v).map_err(err)?;
        let chat = self.db.chat(chat_id, None).map_err(err)?;
        Ok(format!(
            "✅ Reja: {}.\nHar kuni {} da so'rayman. Hisobot beradiganlar /qoshil ni bossin.",
            chat.plan_text(),
            chat.remind_time
        ))
    }

    /// /oqidim, son bilan javob va eslatma tugmalari uchun umumiy.
    fn record(&self, cx: &Ctx, user: &User, pages: i64) -> R {
        let chat = self.chat(cx)?;
        if chat.total_pages <= 0 {
            return self.reply(cx, "Avval kitob hajmini kiriting: /kitob 300");
        }
        let total = chat.total_pages;
        let now = now_in(&chat);
        let today = now.date_naive();
        let (m, _) = self.db.join(chat.id, user.id, &user.display_name(), today).map_err(err)?;
        if m.current_page >= total {
            let t = format!("{}, siz kitobni tugatgansiz 🎉 Yangidan boshlash: /qaytadan", esc(&m.name));
            return self.reply(cx, &t);
        }
        let before = m.current_page;
        let m = self.db.add_report(chat.id, user.id, today, pages, &now.to_rfc3339(), total).map_err(err)?;
        let name = mention(user.id, &m.name);

        if m.current_page >= total {
            let kb = json!({"inline_keyboard": [[{"text": "🔁 Yangidan boshlash", "callback_data": "restart"}]]});
            let t = format!(
                "🎉 {name}, tabriklayman! Kitobni oxirigacha tugatdingiz (bu {}-marta).",
                m.finished_count + 1
            );
            return self.reply_markup(cx, &t, kb);
        }

        let mut t = if pages == 0 {
            format!("{name}, tushunarli, bugun o'qilmadi. Hozir {}-sahifadasiz.", m.current_page)
        } else {
            format!("✅ {name}: +{} sahifa. Hozir {}-sahifadasiz.", m.current_page - before, m.current_page)
        };
        t.push_str(&format!(
            "\n{} {}% · qoldi {} sahifa",
            progress_bar(&m, total),
            m.percent(total),
            m.remaining(total)
        ));
        let target = chat.daily_target();
        if target > 0 {
            t.push_str(&format!(" (≈{} kun)\n{}", m.days_left(target, total), pace_text(&m, &chat, today)));
        }
        self.reply(cx, &t)
    }

    fn restart(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        match self.db.member(chat.id, user.id).map_err(err)? {
            Some(m) if chat.total_pages > 0 && m.current_page >= chat.total_pages => {
                self.db.restart(chat.id, user.id, now_in(&chat).date_naive()).map_err(err)?;
                self.reply(cx, &format!("🔁 {}, yangidan boshlandi. Omad!", mention(user.id, &m.name)))
            }
            _ => self.reply(cx, "Yangidan boshlash kitob tugagach bo'ladi. Sahifani to'g'rilash uchun: /sahifa 0"),
        }
    }

    fn cmd_me(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        let total = chat.total_pages;
        let m = match self.db.member(chat.id, user.id).map_err(err)? {
            Some(m) if m.active => m,
            _ => return self.reply(cx, "Siz ro'yxatda emassiz. Qo'shilish: /qoshil"),
        };
        let today = now_in(&chat).date_naive();
        let today_pages = self.db.pages_on(chat.id, m.user_id, today).map_err(err)?;
        let mut lines = vec![
            format!("👤 <b>{}</b>", esc(&m.name)),
            format!("Sahifa: {} / {}", m.current_page, total),
            format!("{} {}%", progress_bar(&m, total), m.percent(total)),
            format!("Qoldi: {} sahifa", m.remaining(total)),
            format!(
                "Bugun: {}",
                today_pages.map(|p| p.to_string()).unwrap_or_else(|| "— hali javob bermadingiz".into())
            ),
        ];
        let target = chat.daily_target();
        if target > 0 {
            let finish = today + Duration::days(m.days_left(target, total));
            lines.push(format!("Reja bo'yicha tugash: ≈{}", finish.format("%d.%m.%Y")));
            lines.push(pace_text(&m, &chat, today));
        }
        if m.finished_count > 0 {
            lines.push(format!("Tugatilgan: {} marta", m.finished_count));
        }
        self.reply(cx, &lines.join("\n"))
    }

    fn cmd_status(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let total = chat.total_pages;
        let members = self.db.members(chat.id).map_err(err)?;
        if members.is_empty() {
            return self.reply(cx, "Hali hech kim qo'shilmagan. /qoshil");
        }
        let today = now_in(&chat).date_naive();
        let mut lines = vec![format!("📊 <b>Umumiy holat</b> — {}", chat.plan_text()), String::new()];
        let mut answered = 0;
        for (i, m) in members.iter().enumerate() {
            let p = self.db.pages_on(chat.id, m.user_id, today).map_err(err)?;
            if p.is_some() {
                answered += 1;
            }
            let mark = p.map(|p| format!("bugun {p} ✅")).unwrap_or_else(|| "bugun ⏳".into());
            let done = if m.finished_count > 0 { format!(" · 🏅{}", m.finished_count) } else { String::new() };
            lines.push(format!(
                "{}. <b>{}</b> — {}/{} ({}%), qoldi {} · {}{}",
                i + 1,
                esc(&m.name),
                m.current_page,
                total,
                m.percent(total),
                m.remaining(total),
                mark,
                done
            ));
            let pace = pace_text(m, &chat, today);
            if !pace.is_empty() {
                lines.push(format!("    {pace}"));
            }
        }
        lines.push(String::new());
        lines.push(format!("Bugun javob berdi: {answered}/{}", members.len()));
        self.reply(cx, &lines.join("\n"))
    }

    // ---------- eslatmalar

    fn tick(&self) {
        let chats = match self.db.chats_with_plan() {
            Ok(c) => c,
            Err(e) => return eprintln!("xato: {e}"),
        };
        for chat in chats {
            match self.remind(&chat) {
                Ok(()) => {}
                Err(ApiError::Forbidden) => {
                    eprintln!("{}: bot chatdan chiqarilgan, eslatmalar o'chirildi", chat.id);
                    let _ = self.db.set_chat(chat.id, "mode", &Option::<String>::None);
                }
                Err(e) => eprintln!("{}: eslatma yuborilmadi: {e}", chat.id),
            }
        }
    }

    fn remind(&self, chat: &Chat) -> Result<(), ApiError> {
        let now = now_in(chat);
        let Some(first) = reminder_due(chat, now) else { return Ok(()) };
        let pending = self
            .db
            .pending(chat.id, now.date_naive(), chat.total_pages)
            .map_err(|e| ApiError::Other(e.to_string()))?;
        if pending.is_empty() {
            return Ok(());
        }
        let names: Vec<String> = pending.iter().map(|m| mention(m.user_id, &m.name)).collect();
        let names = names.join(", ");
        let mut text = if first {
            format!("📚 Bugungi maqsad: <b>{} sahifa</b>.\n{names}\nBugun necha sahifa o'qidingiz?", chat.daily_target())
        } else {
            format!("⏰ Yana eslataman: {names}\nBugun necha sahifa o'qidingiz? Javobingizni kutyapman.")
        };
        text.push_str("\n\nTugmani bosing yoki shu xabarga javob qilib son yozing.");
        self.api.send(chat.id, &text, None, Some(reminder_keyboard(chat.daily_target())))?;
        self.db
            .set_chat(chat.id, "last_remind_at", &now.to_rfc3339())
            .map_err(|e| ApiError::Other(e.to_string()))
    }
}

fn settings_text(chat: &Chat) -> String {
    let repeat = if chat.repeat_hours > 0 { format!("har {} soatda", chat.repeat_hours) } else { "qayta so'ramaydi".into() };
    format!(
        "⚙️ <b>Sozlamalar</b>\nReja: {}\nEslatma: har kuni {} da, javob bo'lmasa {repeat}, soat {}:00 gacha\nVaqt zonasi: {}",
        chat.plan_text(),
        chat.remind_time,
        chat.until_hour,
        format_offset(chat.utc_offset_min)
    )
}

fn main() {
    let token = std::env::var("BOT_TOKEN").unwrap_or_else(|_| {
        eprintln!("BOT_TOKEN muhit o'zgaruvchisini kiriting (BotFather bergan token).");
        std::process::exit(1);
    });
    let db_path = std::env::var("DB_PATH").unwrap_or_else(|_| "oqish.db".into());
    if let Some(dir) = std::path::Path::new(&db_path).parent().filter(|d| !d.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    let db = Db::open(&db_path).unwrap_or_else(|e| {
        eprintln!("Ma'lumotlar bazasini ochib bo'lmadi ({db_path}): {e}");
        std::process::exit(1);
    });
    let api = Api::new(&token);
    let me = loop {
        match api.get_me() {
            Ok(u) => break u.id,
            Err(e) => {
                eprintln!("Telegram bilan ulanish yo'q: {e}. 5 soniyadan keyin qayta urinaman.");
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
        }
    };
    let bot = Bot { api, db, me };
    eprintln!("Bot ishga tushdi");

    let mut offset = 0;
    let mut last_tick: Option<Instant> = None;
    loop {
        match bot.api.get_updates(offset, 25) {
            Ok(updates) => {
                for u in updates {
                    offset = u.update_id + 1;
                    bot.handle(u);
                }
            }
            Err(e) => {
                eprintln!("getUpdates: {e}");
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
        }
        if last_tick.map_or(true, |t| t.elapsed().as_secs() >= 30) {
            bot.tick();
            last_tick = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat() -> Chat {
        Chat {
            id: 1,
            mode: Some("kun".into()),
            plan_value: Some(30),
            total_pages: 604,
            remind_time: "20:00".into(),
            repeat_hours: 2,
            until_hour: 23,
            utc_offset_min: 300,
            last_remind_at: None,
        }
    }

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn reminder_schedule() {
        let mut c = chat();
        assert_eq!(reminder_due(&c, at("2026-12-11T19:59:00+05:00")), None);
        assert_eq!(reminder_due(&c, at("2026-12-11T20:00:00+05:00")), Some(true));
        c.last_remind_at = Some("2026-12-11T20:00:00+05:00".into());
        assert_eq!(reminder_due(&c, at("2026-12-11T21:30:00+05:00")), None);
        assert_eq!(reminder_due(&c, at("2026-12-11T22:00:00+05:00")), Some(false));
        assert_eq!(reminder_due(&c, at("2026-12-11T23:05:00+05:00")), None);
        assert_eq!(reminder_due(&c, at("2026-12-12T20:01:00+05:00")), Some(true));
        c.repeat_hours = 0;
        assert_eq!(reminder_due(&c, at("2026-12-11T22:00:00+05:00")), None);
    }

    #[test]
    fn plan_math() {
        let c = chat();
        assert_eq!(c.daily_target(), 21);
        let m = Member {
            user_id: 1,
            name: "A".into(),
            current_page: 21,
            finished_count: 0,
            started_on: NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
            active: true,
        };
        let day2 = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        assert_eq!(m.expected_page(day2, 21, 604), 42);
        assert_eq!(m.remaining(604), 583);
        assert_eq!(m.days_left(21, 604), 28);
        assert_eq!(pace_text(&m, &c, day2), "⚠️ rejadan 21 sahifa ortda");
    }

    #[test]
    fn parsing() {
        assert_eq!(parse_offset("+5"), Some(300));
        assert_eq!(parse_offset("-3:30"), Some(-210));
        assert_eq!(parse_offset("x"), None);
        assert_eq!(parse_time("8.05").as_deref(), Some("08:05"));
        assert_eq!(parse_time("25:00"), None);
    }

    #[test]
    fn storage_flow() {
        let db = Db::open(":memory:").unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        db.chat(-1, Some("g")).unwrap();
        db.set_chat(-1, "total_pages", &604i64).unwrap();
        db.set_plan(-1, "kun", 30).unwrap();
        db.join(-1, 1, "Ali", d).unwrap();
        db.join(-1, 2, "Vali", d).unwrap();
        assert_eq!(db.pending(-1, d, 604).unwrap().len(), 2);
        let m = db.add_report(-1, 1, d, 10, "t", 604).unwrap();
        assert_eq!(m.current_page, 10);
        assert_eq!(db.pending(-1, d, 604).unwrap().len(), 1);
        assert_eq!(db.pages_on(-1, 1, d).unwrap(), Some(10));
        let m = db.add_report(-1, 1, d, 1000, "t", 604).unwrap();
        assert_eq!(m.current_page, 604);
        db.restart(-1, 1, d).unwrap();
        let m = db.member(-1, 1).unwrap().unwrap();
        assert_eq!((m.current_page, m.finished_count), (0, 1));
        assert!(db.leave(-1, 2).unwrap());
        assert_eq!(db.members(-1).unwrap().len(), 1);
    }
}
