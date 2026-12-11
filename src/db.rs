//! SQLite ombori: chat sozlamalari, a'zolar va kunlik hisobotlar.

use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension, Row, ToSql};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (
    chat_id        INTEGER PRIMARY KEY,
    title          TEXT,
    mode           TEXT,                -- 'kun' (N kunda tugatish) yoki 'sahifa' (kuniga N sahifa)
    plan_value     INTEGER,
    total_pages    INTEGER NOT NULL DEFAULT 0,
    remind_time    TEXT NOT NULL DEFAULT '20:00',
    repeat_hours   INTEGER NOT NULL DEFAULT 2,
    until_hour     INTEGER NOT NULL DEFAULT 23,
    utc_offset_min INTEGER NOT NULL DEFAULT 300,
    last_remind_at TEXT,
    morning_time   TEXT DEFAULT '06:00',
    last_morning_on TEXT,
    start_date     TEXT
);
CREATE TABLE IF NOT EXISTS members (
    chat_id        INTEGER NOT NULL,
    user_id        INTEGER NOT NULL,
    name           TEXT NOT NULL,
    current_page   INTEGER NOT NULL DEFAULT 0,
    finished_count INTEGER NOT NULL DEFAULT 0,
    started_on     TEXT NOT NULL,
    active         INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (chat_id, user_id)
);
CREATE TABLE IF NOT EXISTS reports (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_id    INTEGER NOT NULL,
    user_id    INTEGER NOT NULL,
    day        TEXT NOT NULL,
    pages      INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_reports_day ON reports(chat_id, day);
";

const DAY: &str = "%Y-%m-%d";

pub fn ceil_div(a: i64, b: i64) -> i64 {
    if b <= 0 { 0 } else { (a + b - 1) / b }
}

#[derive(Debug, Clone)]
pub struct Chat {
    pub id: i64,
    pub mode: Option<String>,
    pub plan_value: Option<i64>,
    pub total_pages: i64,
    pub remind_time: String,
    pub repeat_hours: i64,
    pub until_hour: i64,
    pub utc_offset_min: i64,
    pub last_remind_at: Option<String>,
    /// Ertalabki vazifa xabari vaqti; `None` — o'chirilgan.
    pub morning_time: Option<String>,
    pub last_morning_on: Option<String>,
    /// Guruh rejasi boshlangan kun (1-kun).
    pub start_date: Option<NaiveDate>,
}

impl Chat {
    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(Chat {
            id: r.get("chat_id")?,
            mode: r.get("mode")?,
            plan_value: r.get("plan_value")?,
            total_pages: r.get("total_pages")?,
            remind_time: r.get("remind_time")?,
            repeat_hours: r.get("repeat_hours")?,
            until_hour: r.get("until_hour")?,
            utc_offset_min: r.get("utc_offset_min")?,
            last_remind_at: r.get("last_remind_at")?,
            morning_time: r.get("morning_time")?,
            last_morning_on: r.get("last_morning_on")?,
            start_date: r
                .get::<_, Option<String>>("start_date")?
                .and_then(|d| NaiveDate::parse_from_str(&d, DAY).ok()),
        })
    }

    pub fn has_plan(&self) -> bool {
        self.total_pages > 0 && self.mode.is_some() && self.plan_value.unwrap_or(0) > 0
    }

    /// Bir kunlik maqsad (sahifa).
    pub fn daily_target(&self) -> i64 {
        if !self.has_plan() {
            return 0;
        }
        let v = self.plan_value.unwrap_or(0);
        if self.mode.as_deref() == Some("sahifa") { v } else { ceil_div(self.total_pages, v) }
    }

    /// Bugun rejaning nechanchi kuni (1 dan boshlab).
    pub fn day_number(&self, today: NaiveDate) -> Option<i64> {
        self.start_date.map(|s| ((today - s).num_days() + 1).max(0))
    }

    /// Umumiy jadval bo'yicha shu kun oxirigacha yetiladigan sahifa.
    pub fn goal(&self, day: NaiveDate) -> Option<i64> {
        self.day_number(day).map(|d| (d * self.daily_target()).min(self.total_pages))
    }

    pub fn plan_text(&self) -> String {
        if self.total_pages <= 0 {
            return "kitob hajmi kiritilmagan".into();
        }
        if !self.has_plan() {
            return format!("{} sahifa, reja hali belgilanmagan", self.total_pages);
        }
        let v = self.plan_value.unwrap_or(0);
        if self.mode.as_deref() == Some("sahifa") {
            format!("kuniga {v} sahifa (≈{} kunda tugaydi)", ceil_div(self.total_pages, v))
        } else {
            format!("{v} kunda tugatish (kuniga ≈{} sahifa)", self.daily_target())
        }
    }
}

#[derive(Debug, Clone)]
pub struct Member {
    pub user_id: i64,
    pub name: String,
    pub current_page: i64,
    pub finished_count: i64,
    pub started_on: NaiveDate,
    pub active: bool,
}

impl Member {
    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let started: String = r.get("started_on")?;
        Ok(Member {
            user_id: r.get("user_id")?,
            name: r.get("name")?,
            current_page: r.get("current_page")?,
            finished_count: r.get("finished_count")?,
            started_on: NaiveDate::parse_from_str(&started, DAY).unwrap_or_default(),
            active: r.get::<_, i64>("active")? != 0,
        })
    }

    pub fn remaining(&self, total: i64) -> i64 {
        (total - self.current_page).max(0)
    }

    pub fn percent(&self, total: i64) -> i64 {
        if total <= 0 { 0 } else { (self.current_page * 100 + total / 2) / total }
    }

    /// Reja bo'yicha bugun nechanchi sahifada bo'lishi kerak edi.
    pub fn expected_page(&self, today: NaiveDate, target: i64, total: i64) -> i64 {
        let days = ((today - self.started_on).num_days() + 1).max(0);
        (days * target).min(total)
    }

    pub fn days_left(&self, target: i64, total: i64) -> i64 {
        ceil_div(self.remaining(total), target)
    }
}

pub struct Db {
    c: Connection,
}

impl Db {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let c = Connection::open(path)?;
        c.execute_batch("PRAGMA journal_mode=WAL;")?;
        c.execute_batch(SCHEMA)?;
        // Eski bazalar uchun yangi ustunlar (bor bo'lsa xato beradi — e'tiborsiz).
        let _ = c.execute("ALTER TABLE chats ADD COLUMN morning_time TEXT DEFAULT '06:00'", []);
        let _ = c.execute("ALTER TABLE chats ADD COLUMN last_morning_on TEXT", []);
        let _ = c.execute("ALTER TABLE chats ADD COLUMN start_date TEXT", []);
        Ok(Db { c })
    }

    // ---------- chats

    pub fn chat(&self, id: i64, title: Option<&str>) -> rusqlite::Result<Chat> {
        self.c.execute(
            "INSERT INTO chats(chat_id, title) VALUES (?1, ?2)
             ON CONFLICT(chat_id) DO UPDATE SET title = COALESCE(?2, title)",
            params![id, title],
        )?;
        self.c.query_row("SELECT * FROM chats WHERE chat_id = ?1", [id], Chat::from_row)
    }

    pub fn chats_with_plan(&self) -> rusqlite::Result<Vec<Chat>> {
        let mut st = self.c.prepare("SELECT * FROM chats WHERE mode IS NOT NULL AND total_pages > 0")?;
        let rows = st.query_map([], Chat::from_row)?;
        rows.collect()
    }

    /// `column` faqat dastur ichidagi o'zgarmas nomlardan keladi.
    pub fn set_chat(&self, id: i64, column: &str, value: &dyn ToSql) -> rusqlite::Result<()> {
        self.c.execute(&format!("UPDATE chats SET {column} = ?1 WHERE chat_id = ?2"), params![value, id])?;
        Ok(())
    }

    pub fn set_plan(&self, id: i64, mode: &str, value: i64) -> rusqlite::Result<()> {
        self.c.execute(
            "UPDATE chats SET mode = ?1, plan_value = ?2 WHERE chat_id = ?3",
            params![mode, value, id],
        )?;
        Ok(())
    }

    // ---------- members

    pub fn member(&self, chat: i64, user: i64) -> rusqlite::Result<Option<Member>> {
        self.c
            .query_row(
                "SELECT * FROM members WHERE chat_id = ?1 AND user_id = ?2",
                [chat, user],
                Member::from_row,
            )
            .optional()
    }

    /// (a'zo, yangi qo'shildimi)
    pub fn join(&self, chat: i64, user: i64, name: &str, today: NaiveDate) -> rusqlite::Result<(Member, bool)> {
        let existing = self.member(chat, user)?;
        let is_new = !matches!(existing, Some(ref m) if m.active);
        match existing {
            Some(_) => {
                self.c.execute(
                    "UPDATE members SET name = ?1, active = 1 WHERE chat_id = ?2 AND user_id = ?3",
                    params![name, chat, user],
                )?;
            }
            None => {
                self.c.execute(
                    "INSERT INTO members(chat_id, user_id, name, started_on) VALUES (?1, ?2, ?3, ?4)",
                    params![chat, user, name, today.format(DAY).to_string()],
                )?;
            }
        }
        Ok((self.member(chat, user)?.expect("a'zo hozirgina yozildi"), is_new))
    }

    pub fn leave(&self, chat: i64, user: i64) -> rusqlite::Result<bool> {
        let n = self.c.execute(
            "UPDATE members SET active = 0 WHERE chat_id = ?1 AND user_id = ?2 AND active = 1",
            [chat, user],
        )?;
        Ok(n > 0)
    }

    pub fn members(&self, chat: i64) -> rusqlite::Result<Vec<Member>> {
        let mut st = self.c.prepare(
            "SELECT * FROM members WHERE chat_id = ?1 AND active = 1 ORDER BY current_page DESC, name",
        )?;
        let rows = st.query_map([chat], Member::from_row)?;
        rows.collect()
    }

    pub fn set_page(&self, chat: i64, user: i64, page: i64) -> rusqlite::Result<()> {
        self.c.execute(
            "UPDATE members SET current_page = ?1 WHERE chat_id = ?2 AND user_id = ?3",
            params![page, chat, user],
        )?;
        Ok(())
    }

    pub fn restart(&self, chat: i64, user: i64, today: NaiveDate) -> rusqlite::Result<()> {
        self.c.execute(
            "UPDATE members SET current_page = 0, finished_count = finished_count + 1, started_on = ?1
             WHERE chat_id = ?2 AND user_id = ?3",
            params![today.format(DAY).to_string(), chat, user],
        )?;
        Ok(())
    }

    // ---------- reports

    /// Hisobotni yozadi va a'zoni oldinga suradi. `pages = 0` — "bugun o'qilmadi" javobi.
    pub fn add_report(
        &self,
        chat: i64,
        user: i64,
        day: NaiveDate,
        pages: i64,
        now: &str,
        total: i64,
    ) -> rusqlite::Result<Member> {
        self.c.execute(
            "INSERT INTO reports(chat_id, user_id, day, pages, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![chat, user, day.format(DAY).to_string(), pages, now],
        )?;
        self.c.execute(
            "UPDATE members SET current_page = MIN(?1, current_page + ?2) WHERE chat_id = ?3 AND user_id = ?4",
            params![total, pages, chat, user],
        )?;
        Ok(self.member(chat, user)?.expect("a'zo mavjud"))
    }

    /// Bugundan oldin hisobot bergan-bermaganini bildiradi.
    pub fn has_history_before(&self, chat: i64, user: i64, day: NaiveDate) -> rusqlite::Result<bool> {
        self.c.query_row(
            "SELECT EXISTS(SELECT 1 FROM reports WHERE chat_id = ?1 AND user_id = ?2 AND day < ?3)",
            params![chat, user, day.format(DAY).to_string()],
            |r| r.get(0),
        )
    }

    pub fn pages_on(&self, chat: i64, user: i64, day: NaiveDate) -> rusqlite::Result<Option<i64>> {
        let (n, sum): (i64, i64) = self.c.query_row(
            "SELECT COUNT(*), COALESCE(SUM(pages), 0) FROM reports WHERE chat_id = ?1 AND user_id = ?2 AND day = ?3",
            params![chat, user, day.format(DAY).to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(if n > 0 { Some(sum) } else { None })
    }

    /// Bugun hali javob bermagan, kitobni tugatmagan faol a'zolar.
    pub fn pending(&self, chat: i64, day: NaiveDate, total: i64) -> rusqlite::Result<Vec<Member>> {
        let mut st = self.c.prepare(
            "SELECT m.* FROM members m
             WHERE m.chat_id = ?1 AND m.active = 1 AND m.current_page < ?2
               AND NOT EXISTS (SELECT 1 FROM reports r
                               WHERE r.chat_id = m.chat_id AND r.user_id = m.user_id AND r.day = ?3)
             ORDER BY m.name",
        )?;
        let rows = st.query_map(params![chat, total, day.format(DAY).to_string()], Member::from_row)?;
        rows.collect()
    }
}
