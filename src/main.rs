//! Kunlik o'qish rejasini kuzatuvchi Telegram bot.
//!
//! Har tong a'zolarga bugungi vazifasini yuboradi, kechqurun necha sahifa
//! o'qilganini so'raydi va javob bermaguncha bir necha soatda qayta eslatadi.
//! Har kimning qayerga kelganini eslab qoladi va qancha qolganini aytadi.

mod db;
mod tg;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, Timelike, Utc};
use db::{Chat, Db, Member};
use serde_json::{json, Value};
use std::time::Instant;
use tg::{Api, ApiError, CallbackQuery, ChatInfo, Message, User};

/// Bitta sahifa soni uchun ruxsat etilgan eng katta qiymat.
const MAX_PAGES: i64 = 100_000;

const WISHES: &[&str] = &[
    "Kuningiz xayrli va unumli o'tsin!",
    "Har bir sahifa — maqsad sari yana bir qadam. Siz uddalaysiz!",
    "Oz-ozdan, lekin har kuni — eng katta kuch shunda.",
    "Bugun ham bir-birimizga ilhom bo'laylik!",
    "Sabr va izchillik — muvaffaqiyat kaliti. Omad!",
    "Yangi kun — yangi imkoniyat. Boshladik!",
    "Xotirjamlik va diqqat tilayman, o'qishingiz yengil bo'lsin!",
    "Kecha qilganingizdan bugun bir qadam oldinda bo'ling!",
];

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

/// A'zo shu kun oxirigacha qaysi sahifaga yetishi kerak.
/// Odatda guruhning umumiy jadvali; kitobni tugatib qaytadan boshlaganlar uchun o'z jadvali.
fn goal_for(m: &Member, chat: &Chat, day: NaiveDate) -> i64 {
    match chat.goal(day) {
        Some(g) if m.finished_count == 0 => g,
        _ => m.expected_page(day, chat.daily_target(), chat.total_pages),
    }
}

fn pace_text(m: &Member, chat: &Chat, today: NaiveDate) -> String {
    if chat.daily_target() == 0 {
        return String::new();
    }
    let goal = goal_for(m, chat, today);
    let yesterday = goal_for(m, chat, today - Duration::days(1));
    let cur = m.current_page;
    if cur < yesterday {
        format!("⚠️ rejadan {} sahifa ortda (bugun {goal}-sahifagacha o'qish kerak)", yesterday - cur)
    } else if cur < goal {
        format!("🎯 bugungi maqsad {goal}-sahifa — yana {} sahifa", goal - cur)
    } else if cur == goal {
        "✅ bugungi vazifa bajarilgan".into()
    } else {
        format!("🚀 rejadan {} sahifa oldinda", cur - goal)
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

fn today_at(now: DateTime<FixedOffset>, hhmm: &str) -> Option<DateTime<FixedOffset>> {
    let t = NaiveTime::parse_from_str(hhmm, "%H:%M").ok()?;
    now.date_naive().and_time(t).and_local_timezone(*now.offset()).single()
}

/// Kechki so'rov kerakmi? `Some(true)` — bugungi birinchi, `Some(false)` — takroriy, `None` — hozir emas.
pub fn reminder_due(chat: &Chat, now: DateTime<FixedOffset>) -> Option<bool> {
    let start = today_at(now, &chat.remind_time)?;
    let until = if chat.until_hour > start.hour() as i64 { chat.until_hour } else { 24 };
    if now < start || now.hour() as i64 >= until {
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

/// Ertalabki vazifa xabari hozir yuborilishi kerakmi?
pub fn morning_due(chat: &Chat, now: DateTime<FixedOffset>) -> bool {
    let Some(start) = chat.morning_time.as_deref().and_then(|t| today_at(now, t)) else { return false };
    let today = now.date_naive().format("%Y-%m-%d").to_string();
    let evening = today_at(now, &chat.remind_time);
    now >= start
        && evening.map_or(true, |e| now < e || e <= start)
        && chat.last_morning_on.as_deref() != Some(today.as_str())
}

// ------------------------------------------------------------------ klaviaturalar

fn btn(text: &str, data: &str) -> Value {
    json!({"text": text, "callback_data": data})
}

fn kb(rows: Vec<Vec<Value>>) -> Value {
    json!({ "inline_keyboard": rows })
}

fn menu_kb() -> Value {
    kb(vec![
        vec![btn("📖 Bugun o'qidim", "m:read")],
        vec![btn("👤 Holatim", "m:me"), btn("📊 Umumiy holat", "m:status")],
        vec![btn("👥 Ishtirokchilar", "m:people"), btn("➕ Qo'shilish", "m:join")],
        vec![btn("❓ Qanday ishlaydi", "m:help"), btn("⚙️ Sozlamalar", "m:set")],
    ])
}

fn back_kb() -> Value {
    kb(vec![vec![btn("⬅️ Menyu", "m:main")]])
}

fn read_kb(target: i64) -> Value {
    let mut rows = Vec::new();
    if target > 0 {
        rows.push(vec![btn(&format!("✅ Vazifa bajarildi — {target} sahifa"), &format!("r:{target}"))]);
    }
    let nums = |ns: &[i64]| ns.iter().map(|n| btn(&n.to_string(), &format!("r:{n}"))).collect::<Vec<_>>();
    rows.push(nums(&[1, 2, 3, 5]));
    rows.push(nums(&[10, 15, 20, 30]));
    rows.push(vec![btn("✍️ Boshqa son", "r:other"), btn("❌ Bugun o'qimadim", "r:0")]);
    kb(rows)
}

fn after_record_kb() -> Value {
    kb(vec![vec![btn("👤 Holatim", "m:me"), btn("📊 Umumiy holat", "m:status")]])
}

fn settings_kb() -> Value {
    kb(vec![
        vec![btn("🎯 Reja", "s:plan"), btn("🌅 Ertalabki xabar", "s:morning")],
        vec![btn("🌙 Kechki so'rov", "s:evening"), btn("🔁 Takror", "s:repeat")],
        vec![btn("⬅️ Menyu", "m:main")],
    ])
}

/// Tanlangan qiymat oldiga belgi qo'yadi.
fn pick(label: &str, selected: bool) -> String {
    if selected { format!("● {label}") } else { label.to_string() }
}

fn submenu_kb(chat: &Chat, what: &str) -> Value {
    let back = vec![btn("⬅️ Orqaga", "m:set")];
    match what {
        "plan" => {
            let sel = |m: &str, v: i64| chat.mode.as_deref() == Some(m) && chat.plan_value == Some(v);
            let p = |m: &str, v: i64, l: &str| btn(&pick(l, sel(m, v)), &format!("plan:{m}:{v}"));
            kb(vec![
                vec![p("kun", 30, "30 kunda"), p("kun", 60, "60 kunda"), p("kun", 90, "90 kunda")],
                vec![p("sahifa", 1, "Kuniga 1"), p("sahifa", 2, "Kuniga 2"), p("sahifa", 5, "Kuniga 5")],
                vec![p("sahifa", 10, "Kuniga 10"), p("sahifa", 20, "Kuniga 20")],
                back,
            ])
        }
        "morning" => {
            let cur = chat.morning_time.as_deref();
            let t = |v: &str| btn(&pick(v, cur == Some(v)), &format!("set:morning:{v}"));
            kb(vec![
                vec![t("05:00"), t("05:30"), t("06:00")],
                vec![t("07:00"), t("08:00"), t("09:00")],
                vec![btn(&pick("🔕 O'chirish", cur.is_none()), "set:morning:off")],
                back,
            ])
        }
        "evening" => {
            let t = |v: &str| btn(&pick(v, chat.remind_time == v), &format!("set:evening:{v}"));
            kb(vec![vec![t("19:00"), t("20:00"), t("21:00")], vec![t("21:30"), t("22:00")], back])
        }
        _ => {
            let r = |h: i64, l: &str| btn(&pick(l, chat.repeat_hours == h), &format!("set:repeat:{h}"));
            kb(vec![
                vec![r(1, "Har 1 soatda"), r(2, "Har 2 soatda"), r(3, "Har 3 soatda")],
                vec![r(0, "Qayta so'ramaslik")],
                back,
            ])
        }
    }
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
    /// Tugma bosilgan xabar: menyu shu xabarning o'zida almashadi.
    edit: Option<i64>,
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

    /// Tugmadan kelgan bo'lsa o'sha xabarni almashtiradi, aks holda yangi xabar yuboradi.
    fn show(&self, cx: &Ctx, text: &str, markup: Value) -> R {
        match cx.edit {
            Some(id) => self.api.edit(cx.chat.id, id, text, Some(markup)).map_err(err),
            None => self.reply_markup(cx, text, markup),
        }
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
        let cx = Ctx { chat: &m.chat, reply_to: Some(m.message_id), edit: None };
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
            "start" | "menu" | "menyu" => self.menu(cx),
            "help" | "yordam" => self.help(cx),
            "sozlash" => {
                if self.require_admin(cx, from.id)? {
                    self.settings(cx)?;
                }
                Ok(())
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
                        if chat.has_plan() {
                            self.reply(cx, &format!("✅ Kitob hajmi: {n} sahifa."))
                        } else {
                            self.reply_markup(
                                cx,
                                &format!("✅ Kitob hajmi: {n} sahifa.\n\nEndi rejani tanlang 👇"),
                                submenu_kb(&chat, "plan"),
                            )
                        }
                    }
                    _ => self.reply(cx, "Kitob necha sahifa? Masalan: <code>/kitob 300</code>"),
                }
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
                    _ => {
                        let chat = self.chat(cx)?;
                        self.reply_markup(cx, "🎯 Rejani tanlang:", submenu_kb(&chat, "plan"))
                    }
                }
            }
            "vaqt" | "ertalab" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                let what = if cmd == "vaqt" { "evening" } else { "morning" };
                match args.first() {
                    Some(v) => {
                        let text = self.apply_setting(cx.chat.id, what, v)?;
                        self.reply(cx, &text)
                    }
                    None => {
                        let chat = self.chat(cx)?;
                        self.reply_markup(cx, "Vaqtni tanlang:", submenu_kb(&chat, what))
                    }
                }
            }
            "takror" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                self.chat(cx)?;
                match args.first() {
                    Some(v) => {
                        let text = self.apply_setting(cx.chat.id, "repeat", v)?;
                        self.reply(cx, &text)
                    }
                    None => {
                        let chat = self.chat(cx)?;
                        self.reply_markup(cx, "Javob bo'lmasa qanchada qayta so'ray?", submenu_kb(&chat, "repeat"))
                    }
                }
            }
            "kun" => {
                if !self.require_admin(cx, from.id)? {
                    return Ok(());
                }
                let chat = self.chat(cx)?;
                match arg_num(0) {
                    Some(d) if (1..=3650).contains(&d) => {
                        let today = now_in(&chat).date_naive();
                        let start = today - Duration::days(d - 1);
                        self.db.set_chat(chat.id, "start_date", &start.format("%Y-%m-%d").to_string()).map_err(err)?;
                        let chat = self.chat(cx)?;
                        let goal = chat.goal(today).unwrap_or(0);
                        self.reply(
                            cx,
                            &format!(
                                "📅 Bugun {d}-kun (1-kun: {}).\n🎯 Bugun kechgacha hamma {goal}-sahifaga yetishi kerak.",
                                start.format("%d.%m.%Y")
                            ),
                        )
                    }
                    _ => self.reply(cx, "Bugun rejaning nechanchi kuni? Masalan: <code>/kun 3</code>"),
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
                    _ => self.reply(cx, "Masalan: <code>/tugash 23</code>"),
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
                    None => self.reply(cx, "Masalan: <code>/zona +5</code>"),
                }
            }
            "qoshil" => self.join(cx, from),
            "chiq" => {
                let left = self.db.leave(cx.chat.id, from.id).map_err(err)?;
                self.reply(cx, if left { "Ro'yxatdan chiqdingiz. Qaytish uchun /qoshil." } else { "Siz ro'yxatda emassiz." })
            }
            "oqidim" => match arg_num(0) {
                Some(n) if (0..=MAX_PAGES).contains(&n) => self.record(cx, from, n),
                _ => self.ask_pages(cx, from),
            },
            "sahifa" => {
                let chat = self.chat(cx)?;
                if chat.total_pages <= 0 {
                    return self.reply(cx, "Avval kitob hajmini kiriting: <code>/kitob 300</code>");
                }
                match arg_num(0) {
                    Some(p) if (0..=chat.total_pages).contains(&p) => {
                        let now = now_in(&chat);
                        let today = now.date_naive();
                        let (m, _) = self.db.join(chat.id, from.id, &from.display_name(), today).map_err(err)?;
                        // Oldin hisobot bergan bo'lsa va oldinga siljigan bo'lsa — bu bugungi o'qish.
                        let history = self.db.has_history_before(chat.id, from.id, today).map_err(err)?;
                        if history && p > m.current_page {
                            return self.record(cx, from, p - m.current_page);
                        }
                        self.db.set_page(chat.id, from.id, p).map_err(err)?;
                        let m = self.db.member(chat.id, from.id).map_err(err)?.expect("a'zo mavjud");
                        let mut t = format!("📍 Belgilandi: {p}-sahifa. Qoldi {} sahifa.", chat.total_pages - p);
                        let pace = pace_text(&m, &chat, today);
                        if !pace.is_empty() {
                            t.push_str(&format!("\n{pace}"));
                        }
                        self.reply(cx, &t)
                    }
                    _ => self.reply(cx, &format!("Hozir nechanchi sahifadasiz? Masalan: <code>/sahifa 120</code> (0–{})", chat.total_pages)),
                }
            }
            "men" => self.cmd_me(cx, from),
            "holat" => self.status(cx),
            "ishtirokchilar" => self.people(cx),
            "qaytadan" => self.restart(cx, from),
            _ => Ok(()),
        }
    }

    fn on_callback(&self, q: &CallbackQuery) -> R {
        let (Some(msg), Some(data)) = (q.message.as_ref(), q.data.as_deref()) else {
            return self.api.answer_callback(&q.id, None, false).map_err(err);
        };
        let answer = |text: Option<&str>, alert: bool| self.api.answer_callback(&q.id, text, alert).map_err(err);
        // Menyu bo'limlari shu xabarning o'zida ochiladi; shaxsiy javoblar alohida xabar bo'ladi.
        let inplace = Ctx { chat: &msg.chat, reply_to: None, edit: Some(msg.message_id) };
        let reply = Ctx { chat: &msg.chat, reply_to: Some(msg.message_id), edit: None };

        let admin_only = data.starts_with("m:set") || data.starts_with("s:") || data.starts_with("plan:") || data.starts_with("set:");
        if admin_only && !self.is_admin(&msg.chat, q.from.id) {
            return answer(Some("Sozlamalar faqat guruh adminlari uchun"), true);
        }

        match data {
            "m:main" => { answer(None, false)?; self.menu(&inplace) }
            "m:help" => { answer(None, false)?; self.help(&inplace) }
            "m:status" => { answer(None, false)?; self.status(&inplace) }
            "m:people" => { answer(None, false)?; self.people(&inplace) }
            "m:set" => { answer(None, false)?; self.settings(&inplace) }
            "m:me" => { answer(None, false)?; self.cmd_me(&reply, &q.from) }
            "m:join" => { answer(None, false)?; self.join(&reply, &q.from) }
            "m:read" => { answer(None, false)?; self.ask_pages(&reply, &q.from) }
            "r:other" => {
                answer(None, false)?;
                let text = format!(
                    "✍️ {}, necha sahifa o'qidingiz? Shu xabarga javob qilib sonni yozing.",
                    mention(q.from.id, &q.from.display_name())
                );
                let fr = json!({"force_reply": true, "selective": true, "input_field_placeholder": "masalan: 7"});
                self.reply_markup(&reply, &text, fr)
            }
            "restart" => { answer(None, false)?; self.restart(&reply, &q.from) }
            _ => {
                if let Some(n) = data.strip_prefix("r:").and_then(|s| s.parse::<i64>().ok()) {
                    let toast = if n == 0 { "Belgilandi".to_string() } else { format!("+{n} sahifa ✅") };
                    answer(Some(&toast), false)?;
                    return self.record(&reply, &q.from, n);
                }
                if let Some(what) = data.strip_prefix("s:") {
                    answer(None, false)?;
                    let chat = self.chat(&inplace)?;
                    let title = match what {
                        "plan" => "🎯 <b>Reja</b>\nKitobni necha kunda tugatamiz yoki kuniga necha sahifa o'qiymiz?",
                        "morning" => "🌅 <b>Ertalabki xabar</b>\nHar tong shu vaqtda har kimga bugungi vazifasini yuboraman.",
                        "evening" => "🌙 <b>Kechki so'rov</b>\nShu vaqtda bugun necha sahifa o'qilganini so'rayman.",
                        _ => "🔁 <b>Takror</b>\nJavob bermaganlardan qanchada qayta so'ray?",
                    };
                    return self.show(&inplace, title, submenu_kb(&chat, what));
                }
                if let Some(rest) = data.strip_prefix("plan:") {
                    let (mode, v) = rest.split_once(':').unwrap_or(("", ""));
                    let text = self.set_plan(msg.chat.id, mode, v.parse().unwrap_or(0))?;
                    answer(Some(text.lines().next().unwrap_or("")), false)?;
                    return self.settings(&inplace);
                }
                if let Some(rest) = data.strip_prefix("set:") {
                    let (what, v) = rest.split_once(':').unwrap_or(("", ""));
                    self.chat(&inplace)?;
                    let text = self.apply_setting(msg.chat.id, what, v)?;
                    answer(Some(&text), false)?;
                    return self.settings(&inplace);
                }
                answer(None, false)
            }
        }
    }

    // ---------- ko'rinishlar

    fn menu(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let members = self.db.members(chat.id).map_err(err)?;
        let today = now_in(&chat).date_naive();
        let pending = self.db.pending(chat.id, today, chat.total_pages.max(1)).map_err(err)?.len();
        let mut t = String::from("📚 <b>Kunlik o'qish</b>\n\n");
        if chat.has_plan() {
            t.push_str(&format!("🎯 Reja: {}\n", chat.plan_text()));
            if let (Some(d), Some(g)) = (chat.day_number(today), chat.goal(today)) {
                t.push_str(&format!("📅 Bugun {d}-kun · maqsad: {g}-sahifagacha\n"));
            }
            t.push_str(&format!("👥 Ishtirokchilar: {}\n", members.len()));
            if !members.is_empty() {
                t.push_str(&format!("✅ Bugun belgilagan: {}/{}\n", members.len() - pending, members.len()));
            }
            t.push_str("\nKerakli bo'limni tanlang 👇");
        } else {
            t.push_str(
                "Boshlash uchun admin kitob hajmini yozsin:\n<code>/kitob 300</code>\nkeyin ⚙️ Sozlamalar → 🎯 Reja.",
            );
        }
        self.show(cx, &t, menu_kb())
    }

    fn help(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let mut steps = vec!["<b>➕ Qo'shilish</b> tugmasini bosing — ro'yxatga kirasiz.".to_string()];
        if let Some(m) = &chat.morning_time {
            steps.push(format!("Har tong <b>{m}</b> da bugungi vazifangizni yuboraman."));
        }
        steps.push(format!(
            "Kechqurun <b>{}</b> da so'rayman — o'qigan sahifangiz sonini tugma bilan belgilang.",
            chat.remind_time
        ));
        if chat.repeat_hours > 0 {
            steps.push(format!("Javob bermasangiz, har {} soatda eslatib turaman.", chat.repeat_hours));
        }
        steps.push("Qayerga kelganingizni o'zim eslab qolaman va qancha qolganini aytaman.".into());
        let digits = ["1️⃣", "2️⃣", "3️⃣", "4️⃣", "5️⃣", "6️⃣"];
        let mut t = String::from("❓ <b>Qanday ishlaydi</b>\n\n");
        for (i, s) in steps.iter().enumerate() {
            t.push_str(&format!("{} {s}\n", digits[i]));
        }
        t.push_str(
            "\n💡 Oldin boshlagan bo'lsangiz, qayerdaligingizni yozing: <code>/sahifa 120</code>\n\
             💡 Istalgan payt belgilash: <b>📖 Bugun o'qidim</b> tugmasi yoki <code>/oqidim 5</code>\n\
             💡 Menyuni qayta ochish: /menu",
        );
        self.show(cx, &t, back_kb())
    }

    fn settings(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let book = if chat.total_pages > 0 { format!("{} sahifa", chat.total_pages) } else { "kiritilmagan".into() };
        let morning = chat.morning_time.clone().unwrap_or_else(|| "o'chirilgan".into());
        let repeat = if chat.repeat_hours > 0 { format!("har {} soatda", chat.repeat_hours) } else { "yo'q".into() };
        let t = format!(
            "⚙️ <b>Sozlamalar</b>\n\n\
             📘 Kitob: {book}\n\
             🎯 Reja: {}\n\
             📅 {}\n\
             🌅 Ertalabki xabar: {morning}\n\
             🌙 Kechki so'rov: {}\n\
             🔁 Qayta so'rash: {repeat} (soat {}:00 gacha)\n\
             🕐 Vaqt zonasi: {}\n\n\
             <i>Kitob hajmi: /kitob 300 · bugungi kunni to'g'rilash: /kun 3</i>",
            chat.plan_text(),
            chat
                .day_number(now_in(&chat).date_naive())
                .map(|d| format!("Bugun {d}-kun"))
                .unwrap_or_else(|| "Boshlanish kuni belgilanmagan (/kun 1)".into()),
            chat.remind_time,
            chat.until_hour,
            format_offset(chat.utc_offset_min)
        );
        self.show(cx, &t, settings_kb())
    }

    fn status(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let total = chat.total_pages;
        let members = self.db.members(chat.id).map_err(err)?;
        let back = kb(vec![vec![btn("🔄 Yangilash", "m:status"), btn("⬅️ Menyu", "m:main")]]);
        if members.is_empty() {
            return self.show(cx, "Hali hech kim qo'shilmagan. <b>➕ Qo'shilish</b> tugmasini bosing.", menu_kb());
        }
        let today = now_in(&chat).date_naive();
        let mut head = format!("📊 <b>Umumiy holat</b>\n🎯 {}", chat.plan_text());
        if let (Some(d), Some(g)) = (chat.day_number(today), chat.goal(today)) {
            head.push_str(&format!("\n📅 Bugun {d}-kun · maqsad: {g}-sahifagacha"));
        }
        let mut lines = vec![head, String::new()];
        let mut answered = 0;
        for (i, m) in members.iter().enumerate() {
            let p = self.db.pages_on(chat.id, m.user_id, today).map_err(err)?;
            if p.is_some() {
                answered += 1;
            }
            let place = match i {
                0 => "🥇".to_string(),
                1 => "🥈".to_string(),
                2 => "🥉".to_string(),
                _ => format!("{}.", i + 1),
            };
            let mark = p.map(|p| format!("bugun +{p} ✅")).unwrap_or_else(|| "bugun ⏳".into());
            let done = if m.finished_count > 0 { format!(" 🏅×{}", m.finished_count) } else { String::new() };
            lines.push(format!(
                "{place} <b>{}</b>{done} — {}/{} sahifa\n     {} {}% · {mark}",
                esc(&m.name),
                m.current_page,
                total,
                progress_bar(m, total),
                m.percent(total),
            ));
            let pace = pace_text(m, &chat, today);
            if !pace.is_empty() {
                lines.push(format!("     {pace}"));
            }
        }
        lines.push(String::new());
        lines.push(format!("✅ Bugun belgilagan: {answered}/{}", members.len()));
        self.show(cx, &lines.join("\n"), back)
    }

    fn people(&self, cx: &Ctx) -> R {
        let chat = self.chat(cx)?;
        let members = self.db.members(chat.id).map_err(err)?;
        let mut t = format!("👥 <b>Ishtirokchilar</b> ({})\n\n", members.len());
        if members.is_empty() {
            t.push_str("Hali hech kim yo'q. Birinchi bo'ling! 🙂\n");
        }
        for (i, m) in members.iter().enumerate() {
            t.push_str(&format!("{}. {} — {}-sahifa\n", i + 1, esc(&m.name), m.current_page));
        }
        t.push_str("\nQo'shilish uchun <b>➕ Qo'shilish</b> tugmasini bosing.");
        let k = kb(vec![vec![btn("➕ Qo'shilish", "m:join"), btn("⬅️ Menyu", "m:main")]]);
        self.show(cx, &t, k)
    }

    // ---------- amallar

    fn join(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        let (m, new) = self.db.join(chat.id, user.id, &user.display_name(), now_in(&chat).date_naive()).map_err(err)?;
        if new {
            let mut t = format!("🎉 {} ishtirokchilar safiga qo'shildi!\n", mention(user.id, &m.name));
            if chat.has_plan() {
                t.push_str(&format!("🎯 Kunlik vazifa: <b>{} sahifa</b>\n", chat.daily_target()));
            }
            t.push_str("\nOldin boshlagan bo'lsangiz, qayerdaligingizni yozing: <code>/sahifa 40</code>");
            self.reply(cx, &t)
        } else {
            self.reply(
                cx,
                &format!("{}, siz allaqachon ro'yxatdasiz 🙂 Hozir {}-sahifadasiz.", esc(&m.name), m.current_page),
            )
        }
    }

    fn ask_pages(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        let t = format!("📖 {}, bugun necha sahifa o'qidingiz?", mention(user.id, &user.display_name()));
        self.reply_markup(cx, &t, read_kb(chat.daily_target()))
    }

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
        if chat.start_date.is_none() {
            let today = now_in(&chat).date_naive().format("%Y-%m-%d").to_string();
            self.db.set_chat(chat_id, "start_date", &today).map_err(err)?;
        }
        let chat = self.db.chat(chat_id, None).map_err(err)?;
        Ok(format!("✅ Reja: {}.\nIshtirokchilar /menu dagi ➕ Qo'shilish tugmasini bossin.", chat.plan_text()))
    }

    /// what: morning | evening | repeat
    fn apply_setting(&self, chat_id: i64, what: &str, v: &str) -> Result<String, String> {
        let e = |x: rusqlite::Error| x.to_string();
        match what {
            "morning" if v == "off" || v == "yoq" => {
                self.db.set_chat(chat_id, "morning_time", &Option::<String>::None).map_err(e)?;
                Ok("🔕 Ertalabki xabar o'chirildi".into())
            }
            "morning" | "evening" => match parse_time(v) {
                Some(t) => {
                    if what == "morning" {
                        self.db.set_chat(chat_id, "morning_time", &t).map_err(e)?;
                        Ok(format!("🌅 Ertalabki xabar: har kuni {t}"))
                    } else {
                        self.db.set_chat(chat_id, "remind_time", &t).map_err(e)?;
                        self.db.set_chat(chat_id, "last_remind_at", &Option::<String>::None).map_err(e)?;
                        Ok(format!("🌙 Kechki so'rov: har kuni {t}"))
                    }
                }
                None => Ok("Vaqtni shunday yozing: 06:00".into()),
            },
            "repeat" => match v.parse::<i64>() {
                Ok(h) if (0..=12).contains(&h) => {
                    self.db.set_chat(chat_id, "repeat_hours", &h).map_err(e)?;
                    Ok(if h > 0 { format!("🔁 Har {h} soatda qayta so'rayman") } else { "🔁 Qayta so'ramayman".into() })
                }
                _ => Ok("0 dan 12 gacha son yozing".into()),
            },
            _ => Ok(String::new()),
        }
    }

    /// /oqidim, son bilan javob va tugmalar uchun umumiy.
    fn record(&self, cx: &Ctx, user: &User, pages: i64) -> R {
        let chat = self.chat(cx)?;
        if chat.total_pages <= 0 {
            return self.reply(cx, "Avval kitob hajmini kiriting: <code>/kitob 300</code>");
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
            let k = kb(vec![vec![btn("🔁 Yangidan boshlash", "restart")]]);
            let t = format!(
                "🎉🎉🎉\n{name}, tabriklayman! Kitobni oxirigacha tugatdingiz!\nBu sizning {}-marotaba tugatishingiz. Ajoyib natija! 🏆",
                m.finished_count + 1
            );
            return self.reply_markup(cx, &t, k);
        }

        let target = chat.daily_target();
        let mut t = if pages == 0 {
            format!("📝 {name}, bugun o'qilmadi deb belgiladim.\nHech gap yo'q — ertaga davom etamiz 💪\n")
        } else {
            let mut s = format!("✅ <b>{name}</b> — bugun +{} sahifa\n", m.current_page - before);
            if target > 0 && m.current_page >= goal_for(&m, &chat, today) {
                s.push_str("🌟 Bugungi vazifa bajarildi! Zo'r natija!\n");
            }
            s
        };
        t.push_str(&format!(
            "\n📍 Hozir: {}-sahifa\n{} {}%\n📚 Qoldi: {} sahifa",
            m.current_page,
            progress_bar(&m, total),
            m.percent(total),
            m.remaining(total)
        ));
        if target > 0 {
            t.push_str(&format!(" (≈{} kun)\n{}", m.days_left(target, total), pace_text(&m, &chat, today)));
        }
        self.reply_markup(cx, &t, after_record_kb())
    }

    fn restart(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        match self.db.member(chat.id, user.id).map_err(err)? {
            Some(m) if chat.total_pages > 0 && m.current_page >= chat.total_pages => {
                self.db.restart(chat.id, user.id, now_in(&chat).date_naive()).map_err(err)?;
                self.reply(cx, &format!("🔁 {}, yangi bosqich boshlandi. Omad! 💪", mention(user.id, &m.name)))
            }
            _ => self.reply(cx, "Yangidan boshlash kitob tugagach bo'ladi. Sahifani to'g'rilash uchun: /sahifa 0"),
        }
    }

    fn cmd_me(&self, cx: &Ctx, user: &User) -> R {
        let chat = self.chat(cx)?;
        let total = chat.total_pages;
        let m = match self.db.member(chat.id, user.id).map_err(err)? {
            Some(m) if m.active => m,
            _ => {
                let k = kb(vec![vec![btn("➕ Qo'shilish", "m:join")]]);
                return self.reply_markup(cx, "Siz hali ro'yxatda emassiz 🙂", k);
            }
        };
        let today = now_in(&chat).date_naive();
        let today_pages = self.db.pages_on(chat.id, m.user_id, today).map_err(err)?;
        let mut lines = vec![
            format!("👤 <b>{}</b>\n", esc(&m.name)),
            format!("📍 Sahifa: {} / {}", m.current_page, total),
            format!("{} {}%", progress_bar(&m, total), m.percent(total)),
            format!("📚 Qoldi: {} sahifa", m.remaining(total)),
            format!(
                "📅 Bugun: {}",
                today_pages.map(|p| format!("+{p} sahifa ✅")).unwrap_or_else(|| "hali belgilanmagan ⏳".into())
            ),
        ];
        let target = chat.daily_target();
        if target > 0 {
            let finish = today + Duration::days(m.days_left(target, total));
            lines.push(format!("🏁 Taxminiy tugash: {}", finish.format("%d.%m.%Y")));
            lines.push(pace_text(&m, &chat, today));
        }
        if m.finished_count > 0 {
            lines.push(format!("🏅 Tugatilgan: {} marta", m.finished_count));
        }
        let k = if today_pages.is_none() { Some(kb(vec![vec![btn("📖 Bugun o'qidim", "m:read")]])) } else { None };
        match k {
            Some(k) => self.reply_markup(cx, &lines.join("\n"), k),
            None => self.reply(cx, &lines.join("\n")),
        }
    }

    // ---------- avtomatik xabarlar

    fn tick(&self) {
        let chats = match self.db.chats_with_plan() {
            Ok(c) => c,
            Err(e) => return eprintln!("xato: {e}"),
        };
        for chat in chats {
            let res = self.morning(&chat).and_then(|_| self.evening(&chat));
            match res {
                Ok(()) => {}
                Err(ApiError::Forbidden) => {
                    eprintln!("{}: bot chatdan chiqarilgan, eslatmalar o'chirildi", chat.id);
                    let _ = self.db.set_chat(chat.id, "mode", &Option::<String>::None);
                }
                Err(e) => eprintln!("{}: xabar yuborilmadi: {e}", chat.id),
            }
        }
    }

    fn morning(&self, chat: &Chat) -> Result<(), ApiError> {
        let now = now_in(chat);
        if !morning_due(chat, now) {
            return Ok(());
        }
        let today = now.date_naive();
        let dberr = |e: rusqlite::Error| ApiError::Other(e.to_string());
        // Avval belgilab qo'yamiz: xato bo'lsa ham bir kunda ikki marta yubormaslik uchun.
        self.db.set_chat(chat.id, "last_morning_on", &today.format("%Y-%m-%d").to_string()).map_err(dberr)?;

        let total = chat.total_pages;
        let target = chat.daily_target();
        let members: Vec<Member> =
            self.db.members(chat.id).map_err(dberr)?.into_iter().filter(|m| m.current_page < total).collect();
        if members.is_empty() {
            return Ok(());
        }
        let mut t = String::from("🌅 <b>Xayrli tong!</b>\n");
        if let (Some(d), Some(g)) = (chat.day_number(today), chat.goal(today)) {
            t.push_str(&format!("📅 Bugun {d}-kun · maqsad: {g}-sahifagacha\n"));
        }
        t.push_str("\n📋 Bugungi vazifalar:\n");
        for m in &members {
            let goal = goal_for(m, chat, today);
            let pages = goal - m.current_page;
            if pages <= 0 {
                t.push_str(&format!("• {} — ✅ bugungi vazifa bajarilgan\n", mention(m.user_id, &m.name)));
                continue;
            }
            t.push_str(&format!(
                "• {} — <b>{pages} sahifa</b> ({}–{goal})",
                mention(m.user_id, &m.name),
                m.current_page + 1
            ));
            let behind = pages - target;
            if behind > 0 {
                t.push_str(&format!(" · {behind} tasi oldingi kunlardan"));
            }
            t.push('\n');
        }
        let wish = WISHES[today.ordinal0() as usize % WISHES.len()];
        t.push_str(&format!("\n💫 {wish}\n\n🌙 Kechqurun {} da natijani so'rayman.", chat.remind_time));
        let k = kb(vec![vec![btn("📖 O'qidim — belgilash", "m:read")]]);
        self.api.send(chat.id, &t, None, Some(k))
    }

    fn evening(&self, chat: &Chat) -> Result<(), ApiError> {
        let now = now_in(chat);
        let Some(first) = reminder_due(chat, now) else { return Ok(()) };
        let dberr = |e: rusqlite::Error| ApiError::Other(e.to_string());
        let pending = self.db.pending(chat.id, now.date_naive(), chat.total_pages).map_err(dberr)?;
        if pending.is_empty() {
            return Ok(());
        }
        let names: Vec<String> = pending.iter().map(|m| mention(m.user_id, &m.name)).collect();
        let names = names.join(", ");
        let text = if first {
            format!(
                "🌙 <b>Kun yakunlanmoqda</b>\n\n{names}\nBugun necha sahifa o'qidingiz? 📖\n🎯 Vazifa: {} sahifa\n\nPastdagi tugmani bosing 👇",
                chat.daily_target()
            )
        } else {
            format!("⏰ <b>Yana bir eslatma</b>\n\n{names}\nBugungi natijangizni belgilab qo'ying 🙂 👇")
        };
        self.api.send(chat.id, &text, None, Some(read_kb(chat.daily_target())))?;
        self.db.set_chat(chat.id, "last_remind_at", &now.to_rfc3339()).map_err(dberr)
    }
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
    let _ = api.set_commands(&[
        ("menu", "📚 Asosiy menyu"),
        ("oqidim", "📖 Bugun o'qiganimni belgilash"),
        ("men", "👤 Mening holatim"),
        ("holat", "📊 Umumiy holat"),
        ("ishtirokchilar", "👥 Ishtirokchilar"),
        ("qoshil", "➕ Qo'shilish"),
        ("yordam", "❓ Qanday ishlaydi"),
        ("sozlash", "⚙️ Sozlamalar (admin)"),
    ]);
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
            morning_time: Some("06:00".into()),
            last_morning_on: None,
            start_date: NaiveDate::from_ymd_opt(2026, 12, 9),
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
    fn morning_schedule() {
        let mut c = chat();
        assert!(!morning_due(&c, at("2026-12-11T05:59:00+05:00")));
        assert!(morning_due(&c, at("2026-12-11T06:00:00+05:00")));
        assert!(morning_due(&c, at("2026-12-11T13:00:00+05:00")));
        assert!(!morning_due(&c, at("2026-12-11T20:30:00+05:00")));
        c.last_morning_on = Some("2026-12-11".into());
        assert!(!morning_due(&c, at("2026-12-11T07:00:00+05:00")));
        assert!(morning_due(&c, at("2026-12-12T06:01:00+05:00")));
        c.morning_time = None;
        assert!(!morning_due(&c, at("2026-12-12T06:01:00+05:00")));
    }

    #[test]
    fn plan_math() {
        let mut c = chat();
        c.mode = Some("sahifa".into());
        c.plan_value = Some(10);
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        // 9-dekabr 1-kun: 11-dekabr = 3-kun, maqsad 30-sahifa.
        assert_eq!(c.day_number(d(11)), Some(3));
        assert_eq!(c.goal(d(11)), Some(30));
        let mut m = Member {
            user_id: 1,
            name: "A".into(),
            current_page: 26,
            finished_count: 0,
            started_on: d(11),
            active: true,
        };
        assert_eq!(goal_for(&m, &c, d(11)), 30);
        assert_eq!(pace_text(&m, &c, d(11)), "🎯 bugungi maqsad 30-sahifa — yana 4 sahifa");
        m.current_page = 15;
        assert_eq!(pace_text(&m, &c, d(11)), "⚠️ rejadan 5 sahifa ortda (bugun 30-sahifagacha o'qish kerak)");
        m.current_page = 30;
        assert_eq!(pace_text(&m, &c, d(11)), "✅ bugungi vazifa bajarilgan");
        m.current_page = 35;
        assert_eq!(pace_text(&m, &c, d(11)), "🚀 rejadan 5 sahifa oldinda");
        assert_eq!(m.remaining(604), 569);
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
        assert_eq!(db.chat(-1, None).unwrap().morning_time.as_deref(), Some("06:00"));
    }
}
