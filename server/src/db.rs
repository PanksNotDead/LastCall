//! База и все правила: доступ, цены, заявки на оплату, доступ в кредит, приглашения.
//! Бот и админка вызывают одни и те же функции, поэтому правила для них одинаковы. Деньги — в копейках.
use crate::time::{add_months, now, DAY};
use lastcall_core::{hex, link::Access, noise::Hello};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;

pub type Res<T> = Result<T, String>;
fn e<E: std::fmt::Display>(x: E) -> String { x.to_string() }

pub struct Db { c: Connection }

#[derive(Serialize, Clone, Debug, Default)]
pub struct User {
    pub id: i64, pub name: String, pub tg: i64, pub free: bool, pub blocked: bool, pub until: i64, pub devices: i64, pub balance: i64,
    pub ref_by: i64, pub trial_used: bool, pub credit_used: bool, pub credit_until: i64, pub created: i64, pub note: String,
    #[serde(skip)] pub reminded: i64,
    /// Имя отправителя, как его покажет банк: «Иван П.».
    pub payer: String,
    /// Бот ждёт от клиента имя отправителя для этой заявки ("устройства:месяцы").
    #[serde(skip)] pub asking: String,
}
#[derive(Serialize, Clone, Debug)]
pub struct Device { pub id: i64, pub user: i64, #[serde(skip)] pub token: String, pub bound: bool, #[serde(skip)] pub key: Vec<u8>, pub hw: String, pub name: String, #[serde(skip)] pub room_v: String, #[serde(skip)] pub room_b: String, pub seen: i64, pub rx: i64, pub tx: i64 }
#[derive(Serialize, Clone, Debug)]
pub struct Payment { pub id: i64, pub user: i64, pub kind: String, pub devices: i64, pub months: i64, pub amount: i64, pub from_balance: i64, pub status: String, pub created: i64, pub claimed: i64, pub decided: i64, pub credit: bool, pub added: i64, pub bonus: bool }

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings(k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS users(id INTEGER PRIMARY KEY, name TEXT NOT NULL, tg INTEGER UNIQUE, free INTEGER NOT NULL DEFAULT 0, blocked INTEGER NOT NULL DEFAULT 0,
 until INTEGER NOT NULL DEFAULT 0, devices INTEGER NOT NULL DEFAULT 1, balance INTEGER NOT NULL DEFAULT 0, ref_by INTEGER NOT NULL DEFAULT 0, trial_used INTEGER NOT NULL DEFAULT 0,
 credit_used INTEGER NOT NULL DEFAULT 0, credit_until INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL, note TEXT NOT NULL DEFAULT '', reminded INTEGER NOT NULL DEFAULT 0, code TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices(id INTEGER PRIMARY KEY AUTOINCREMENT, user INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE, token TEXT NOT NULL UNIQUE, key BLOB, hw TEXT NOT NULL DEFAULT '', name TEXT NOT NULL DEFAULT '',
 room_v TEXT NOT NULL DEFAULT '', room_b TEXT NOT NULL DEFAULT '', seen INTEGER NOT NULL DEFAULT 0, rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0, reset_at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS payments(id INTEGER PRIMARY KEY AUTOINCREMENT, user INTEGER NOT NULL, kind TEXT NOT NULL, devices INTEGER NOT NULL, months INTEGER NOT NULL, amount INTEGER NOT NULL, from_balance INTEGER NOT NULL DEFAULT 0,
 status TEXT NOT NULL, created INTEGER NOT NULL, claimed INTEGER NOT NULL DEFAULT 0, decided INTEGER NOT NULL DEFAULT 0, credit INTEGER NOT NULL DEFAULT 0, added INTEGER NOT NULL DEFAULT 0, bonus INTEGER NOT NULL DEFAULT 0, nagged INTEGER NOT NULL DEFAULT 0, gift INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS hardware(hw TEXT PRIMARY KEY, user INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS ledger(id INTEGER PRIMARY KEY AUTOINCREMENT, user INTEGER NOT NULL, delta INTEGER NOT NULL, why TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS pay_user ON payments(user, status);
";
/// Настройки, которые можно менять из админки, и их начальные значения.
pub const SETTINGS: [(&str, &str); 13] = [
    ("price_first", "250"), ("price_more", "100"), ("max_devices", "5"), ("trial_days", "2"), ("ref_on", "1"), ("ref_inviter_days", "7"), ("ref_days", "3"),
    ("credit_hours", "24"), ("sbp_bank", ""), ("sbp_name", ""), ("support", ""), ("bot_token", ""), ("admin_names", ""),
];

fn user(r: &Row) -> rusqlite::Result<User> {
    Ok(User { id: r.get("id")?, name: r.get("name")?, tg: r.get::<_, Option<i64>>("tg")?.unwrap_or(0), free: r.get("free")?, blocked: r.get("blocked")?, until: r.get("until")?, devices: r.get("devices")?, balance: r.get("balance")?, ref_by: r.get("ref_by")?, trial_used: r.get("trial_used")?, credit_used: r.get("credit_used")?, credit_until: r.get("credit_until")?, created: r.get("created")?, note: r.get("note")?, reminded: r.get("reminded")?, payer: r.get("payer")?, asking: r.get("asking")? })
}
fn device(r: &Row) -> rusqlite::Result<Device> {
    let key: Option<Vec<u8>> = r.get("key")?;
    Ok(Device { id: r.get("id")?, user: r.get("user")?, token: r.get("token")?, bound: key.is_some(), key: key.unwrap_or_default(), hw: r.get("hw")?, name: r.get("name")?, room_v: r.get("room_v")?, room_b: r.get("room_b")?, seen: r.get("seen")?, rx: r.get("rx")?, tx: r.get("tx")? })
}
fn payment(r: &Row) -> rusqlite::Result<Payment> {
    Ok(Payment { id: r.get("id")?, user: r.get("user")?, kind: r.get("kind")?, devices: r.get("devices")?, months: r.get("months")?, amount: r.get("amount")?, from_balance: r.get("from_balance")?, status: r.get("status")?, created: r.get("created")?, claimed: r.get("claimed")?, decided: r.get("decided")?, credit: r.get("credit")?, added: r.get("added")?, bonus: r.get("bonus")? })
}

impl User {
    /// Окончание доступа с учётом доступа в кредит; 0 — бессрочно.
    pub fn access_until(&self) -> i64 { if self.free { 0 } else { self.until.max(self.credit_until).max(1) } }
    pub fn active(&self) -> bool { !self.blocked && (self.free || self.access_until() > now()) }
}

/// Итог нажатия «Я оплатил».
#[derive(Debug, PartialEq)]
pub enum Claim { Credit(i64), Wait(&'static str) }
#[derive(Debug, Default)]
pub struct Confirmed { pub already: bool, pub user: User, pub inviter: Option<User>, pub inviter_days: i64, pub bonus_days: i64 }

impl Db {
    pub fn open(path: &str) -> Res<Self> {
        let c = Connection::open(path).map_err(e)?;
        c.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA cache_size=-1000;").map_err(e)?;
        c.execute_batch(SCHEMA).map_err(e)?;
        // Поля, добавленные в версии 0.2: в старой базе их нет, ошибку «уже есть» пропускаем.
        for q in ["ALTER TABLE users ADD COLUMN payer TEXT NOT NULL DEFAULT ''", "ALTER TABLE users ADD COLUMN asking TEXT NOT NULL DEFAULT ''", "ALTER TABLE payments ADD COLUMN gift INTEGER NOT NULL DEFAULT 0"] { let _ = c.execute(q, []); }
        Ok(Db { c })
    }
    /// Целая копия базы, даже если сервер сейчас работает.
    pub fn backup(&self, to: &str) -> Res<()> { self.run("VACUUM INTO ?", [to]).map(|_| ()) }
    fn tx<T>(&mut self, f: impl FnOnce(&Self) -> Res<T>) -> Res<T> {
        self.c.execute_batch("BEGIN IMMEDIATE").map_err(e)?;
        match f(self) {
            Ok(v) => { self.c.execute_batch("COMMIT").map_err(e)?; Ok(v) }
            Err(x) => { self.c.execute_batch("ROLLBACK").ok(); Err(x) }
        }
    }
    fn run(&self, q: &str, p: impl rusqlite::Params) -> Res<usize> { self.c.execute(q, p).map_err(e) }

    pub fn get(&self, k: &str) -> String {
        self.c.query_row("SELECT v FROM settings WHERE k=?", [k], |r| r.get(0)).optional().ok().flatten().unwrap_or_else(|| SETTINGS.iter().find(|s| s.0 == k).map_or("", |s| s.1).into())
    }
    pub fn num(&self, k: &str) -> i64 { self.get(k).trim().parse().unwrap_or(0) }
    pub fn set(&self, k: &str, v: &str) -> Res<()> { self.run("INSERT INTO settings VALUES(?,?) ON CONFLICT(k) DO UPDATE SET v=excluded.v", [k, v]).map(|_| ()) }
    pub fn admins(&self) -> Vec<i64> { self.get("admins").split(',').filter_map(|x| x.parse().ok()).collect() }
    pub fn add_admin(&self, tg: i64) -> Res<()> { let mut a = self.admins(); if !a.contains(&tg) { a.push(tg); } self.set("admins", &a.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")) }

    // ── Клиенты ──
    pub fn users(&self) -> Res<Vec<User>> { let mut s = self.c.prepare("SELECT * FROM users ORDER BY name COLLATE NOCASE").map_err(e)?; let r = s.query_map([], user).map_err(e)?.collect::<Result<_, _>>().map_err(e); r }
    pub fn user(&self, id: i64) -> Res<User> { self.c.query_row("SELECT * FROM users WHERE id=?", [id], user).optional().map_err(e)?.ok_or("Клиент не найден".into()) }
    pub fn by_tg(&self, tg: i64) -> Option<User> { self.c.query_row("SELECT * FROM users WHERE tg=?", [tg], user).optional().ok().flatten() }
    pub fn code(&self, id: i64) -> Res<String> { self.c.query_row("SELECT code FROM users WHERE id=?", [id], |r| r.get(0)).map_err(e) }
    pub fn add_user(&mut self, name: &str, tg: i64, free: bool, ref_by: i64) -> Res<User> {
        let name = name.trim();
        if name.is_empty() { return Err("Укажите имя".into()); }
        self.tx(|d| {
            d.run("INSERT INTO users(name,tg,free,ref_by,created,code) VALUES(?,?,?,?,?,?)", params![name.chars().take(60).collect::<String>(), (tg != 0).then_some(tg), free, ref_by, now(), hex(&lastcall_core::random::<8>())])?;
            let id = d.c.last_insert_rowid();
            d.fit_devices(id, 1)?;
            d.user(id)
        })
    }
    /// Имя отправителя; пустое — сбросить. Возвращает, для какой заявки его спрашивали.
    pub fn set_payer(&self, id: i64, payer: &str) -> Res<String> {
        let p: String = payer.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = p.chars().count();
        if !p.is_empty() && (!(2..=40).contains(&n) || !p.chars().all(|c| c.is_alphabetic() || " .-".contains(c))) { return Err("Напишите только имя и первую букву фамилии, например: Иван П.".into()); }
        let asked = self.user(id)?.asking;
        self.run("UPDATE users SET payer=?, asking='' WHERE id=?", params![p, id])?;
        Ok(asked)
    }
    pub fn ask_payer(&self, id: i64, order: &str) -> Res<()> { self.run("UPDATE users SET asking=? WHERE id=?", params![order, id]).map(|_| ()) }
    pub fn edit_user(&self, id: i64, name: Option<&str>, note: Option<&str>, free: Option<bool>, blocked: Option<bool>) -> Res<User> {
        self.user(id)?;
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) { self.run("UPDATE users SET name=? WHERE id=?", params![n, id])?; }
        if let Some(n) = note { self.run("UPDATE users SET note=? WHERE id=?", params![n, id])?; }
        if let Some(f) = free { self.run("UPDATE users SET free=? WHERE id=?", params![f, id])?; }
        if let Some(b) = blocked { self.run("UPDATE users SET blocked=? WHERE id=?", params![b, id])?; }
        self.user(id)
    }
    pub fn delete_user(&self, id: i64) -> Res<()> { self.run("DELETE FROM users WHERE id=?", [id])?; self.run("UPDATE payments SET status='cancelled' WHERE user=? AND status IN('new','claimed')", [id]).map(|_| ()) }
    pub fn set_devices(&mut self, id: i64, n: i64) -> Res<User> {
        if !(1..=20).contains(&n) { return Err("От 1 до 20 устройств".into()); }
        self.tx(|d| { d.run("UPDATE users SET devices=? WHERE id=?", [n, id])?; d.fit_devices(id, n)?; d.user(id) })
    }
    /// Сдвигает срок на `days` дней (можно назад).
    pub fn shift(&self, id: i64, days: i64) -> Res<User> {
        let u = self.user(id)?;
        self.run("UPDATE users SET until=? WHERE id=?", [u.until.max(now()) + days * DAY, id])?;
        self.user(id)
    }
    /// Продлевает на календарные месяцы: от конца срока, а если он прошёл — от сегодня.
    pub fn add_months(&self, id: i64, months: i64) -> Res<User> {
        if !(1..=36).contains(&months) { return Err("От 1 до 36 месяцев".into()); }
        let u = self.user(id)?;
        self.run("UPDATE users SET until=? WHERE id=?", [crate::time::add_months(u.until.max(now()), months), id])?;
        self.user(id)
    }
    /// Ставит конец срока на заданный момент (не в прошлом).
    pub fn set_until(&self, id: i64, until: i64) -> Res<User> {
        if until < now() - DAY { return Err("Дата уже прошла".into()); }
        self.user(id)?;
        self.run("UPDATE users SET until=? WHERE id=?", [until, id])?;
        self.user(id)
    }
    /// Привязывает Telegram к клиенту, заведённому вручную.
    pub fn attach(&mut self, code: &str, tg: i64) -> Res<User> {
        let id: i64 = self.c.query_row("SELECT id FROM users WHERE code=?", [code], |r| r.get(0)).optional().map_err(e)?.ok_or("Ссылка больше не действует")?;
        if self.user(id)?.tg == tg { return self.user(id); }
        self.tx(|d| {
            if let Some(o) = d.by_tg(tg) {
                let paid: i64 = d.c.query_row("SELECT count(*) FROM payments WHERE user=? AND status IN('claimed','confirmed')", [o.id], |r| r.get(0)).map_err(e)?;
                let used: i64 = d.c.query_row("SELECT count(*) FROM devices WHERE user=? AND key IS NOT NULL", [o.id], |r| r.get(0)).map_err(e)?;
                if paid > 0 || used > 0 || o.balance != 0 { return Err("В этом Telegram уже есть другая подписка. Напишите в поддержку".into()); }
                d.run("DELETE FROM users WHERE id=?", [o.id])?;
            }
            // Код одноразовый: пересланная ссылка второй раз не сработает.
            d.run("UPDATE users SET tg=?, code=? WHERE id=?", params![tg, hex(&lastcall_core::random::<8>()), id])?;
            d.user(id)
        })
    }
    pub fn inviter(&self, code: &str) -> i64 { code.parse::<i64>().ok().and_then(|id| self.user(id).ok()).map_or(0, |u| u.id) }
    pub fn invited(&self, id: i64) -> (i64, i64) {
        self.c.query_row("SELECT count(*), coalesce(sum(EXISTS(SELECT 1 FROM payments p WHERE p.user=u.id AND p.bonus=1 AND p.status='confirmed')),0) FROM users u WHERE ref_by=?", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, 0))
    }
    pub fn balance(&self, id: i64, delta: i64, why: &str) -> Res<()> {
        self.run("UPDATE users SET balance=balance+? WHERE id=?", [delta, id])?;
        self.run("INSERT INTO ledger(user,delta,why,at) VALUES(?,?,?,?)", params![id, delta, why, now()]).map(|_| ())
    }

    // ── Устройства ──
    fn fit_devices(&self, id: i64, n: i64) -> Res<()> {
        let have: i64 = self.c.query_row("SELECT count(*) FROM devices WHERE user=?", [id], |r| r.get(0)).map_err(e)?;
        for _ in have..n { self.run("INSERT INTO devices(user,token) VALUES(?,?)", params![id, hex(&lastcall_core::random::<12>())])?; }
        Ok(())
    }
    pub fn devices(&self, id: i64) -> Res<Vec<Device>> { let mut s = self.c.prepare("SELECT * FROM devices WHERE user=? ORDER BY id").map_err(e)?; let r = s.query_map([id], device).map_err(e)?.collect::<Result<_, _>>().map_err(e); r }
    pub fn device(&self, id: i64) -> Res<Device> { self.c.query_row("SELECT * FROM devices WHERE id=?", [id], device).optional().map_err(e)?.ok_or("Устройство не найдено".into()) }
    /// Устройства, которым нужен звонок. Две недели после окончания звонок держим: приложение должно узнать причину отказа.
    pub fn live_devices(&self) -> Res<Vec<Device>> { let mut v = vec![]; for u in self.users()?.iter().filter(|u| u.free || u.access_until() > now() - 14 * DAY) { v.extend(self.devices(u.id)?.into_iter().take(u.devices as usize)); } Ok(v) }
    pub fn set_room(&self, id: i64, video: bool, hash: &str) -> Res<()> { self.run(if video { "UPDATE devices SET room_b=? WHERE id=?" } else { "UPDATE devices SET room_v=? WHERE id=?" }, params![hash, id]).map(|_| ()) }
    pub fn traffic(&self, id: i64, rx: i64, tx: i64) -> Res<()> { self.run("UPDATE devices SET rx=rx+?, tx=tx+?, seen=? WHERE id=?", [rx, tx, now(), id]).map(|_| ()) }
    pub fn link(&self, d: &Device) -> Res<String> {
        if d.room_v.is_empty() || d.room_b.is_empty() { return Err("Звонок для этого устройства ещё создаётся, попробуйте через минуту".into()); }
        Ok(Access { k: self.get("public_key"), t: d.token.clone(), c: vec![d.room_v.clone(), d.room_b.clone()] }.encode())
    }
    /// Освобождает место под другой телефон: старая ссылка перестаёт работать. Клиент — не чаще раза в сутки.
    pub fn reset_device(&self, id: i64, by_admin: bool) -> Res<()> {
        let at: i64 = self.c.query_row("SELECT reset_at FROM devices WHERE id=?", [id], |r| r.get(0)).map_err(e)?;
        if !by_admin && now() - at < DAY { return Err("Менять телефон можно раз в сутки".into()); }
        self.run("UPDATE devices SET key=NULL, hw='', name='', token=?, reset_at=?, seen=0 WHERE id=?", params![hex(&lastcall_core::random::<12>()), now(), id]).map(|_| ())
    }

    /// Проверяет подключение устройства. Ошибка — код для приложения.
    pub fn hello(&self, key: &[u8; 32], h: &Hello) -> Result<(User, Device), &'static str> {
        let d = self.c.query_row("SELECT * FROM devices WHERE token=?", [&h.token], device).optional().map_err(|_| "server")?.ok_or("unknown")?;
        if d.bound && d.key != key { return Err("other_phone"); }
        let u = self.user(d.user).map_err(|_| "unknown")?;
        self.allowed(&u, d.id)?;
        let hw: String = h.hw.chars().take(64).collect();
        let unpaid = !u.free && (u.until < now() || !self.paid_ever(u.id));
        if unpaid && !hw.is_empty() {
            // Пробный период и доступ в кредит — один на телефон, а не на аккаунт Telegram.
            let owner: Option<i64> = self.c.query_row("SELECT user FROM hardware WHERE hw=?", [&hw], |r| r.get(0)).optional().map_err(|_| "server")?;
            if owner.is_some_and(|o| o != u.id) { return Err("trial_used"); }
        }
        if !hw.is_empty() { self.run("INSERT OR IGNORE INTO hardware VALUES(?,?)", params![hw, u.id]).map_err(|_| "server")?; }
        self.run("UPDATE devices SET key=?, hw=?, name=?, seen=? WHERE id=?", params![&key[..], hw, h.name.chars().take(60).collect::<String>(), now(), d.id]).map_err(|_| "server")?;
        Ok((u, self.device(d.id).map_err(|_| "server")?))
    }
    fn allowed(&self, u: &User, device: i64) -> Result<(), &'static str> {
        if u.blocked { return Err("blocked"); }
        if !u.active() { return Err("expired"); }
        let ok = self.devices(u.id).map_err(|_| "server")?.iter().take(u.devices as usize).any(|d| d.id == device);
        if ok { Ok(()) } else { Err("limit") }
    }
    /// Можно ли устройству с этим ключом оставаться на связи.
    pub fn still_allowed(&self, device: i64, key: &[u8]) -> bool { self.device(device).is_ok_and(|d| d.key == key && self.user(d.user).is_ok_and(|u| self.allowed(&u, device).is_ok())) }
    pub fn forget_hardware(&self, user: i64) -> Res<()> { for d in self.devices(user)? { self.run("DELETE FROM hardware WHERE hw=?", [&d.hw])?; } Ok(()) }

    // ── Оплата ──
    pub fn price(&self, devices: i64) -> i64 { (self.num("price_first") + self.num("price_more") * (devices - 1)) * 100 }
    fn paid_ever(&self, id: i64) -> bool { self.c.query_row("SELECT EXISTS(SELECT 1 FROM payments WHERE user=? AND status='confirmed')", [id], |r| r.get(0)).unwrap_or(false) }
    pub fn payment(&self, id: i64) -> Res<Payment> { self.c.query_row("SELECT * FROM payments WHERE id=?", [id], payment).optional().map_err(e)?.ok_or("Заявка не найдена".into()) }
    pub fn payments(&self, only: Option<&str>, limit: i64) -> Res<Vec<Payment>> {
        let mut s = self.c.prepare("SELECT * FROM payments WHERE (?1 IS NULL AND status NOT IN('new','cancelled')) OR status=?1 ORDER BY id DESC LIMIT ?2").map_err(e)?;
        let r = s.query_map(params![only, limit], payment).map_err(e)?.collect::<Result<_, _>>().map_err(e); r
    }
    pub fn trial(&mut self, id: i64) -> Res<User> {
        let days = self.num("trial_days");
        self.tx(|d| {
            let u = d.user(id)?;
            if days <= 0 { return Err("Пробный период сейчас недоступен".into()); }
            if u.trial_used || d.paid_ever(id) { return Err("Пробный период уже использован".into()); }
            d.run("UPDATE users SET trial_used=1, until=? WHERE id=?", [now() + days * DAY, id])?;
            d.user(id)
        })
    }
    fn check_order(&self, devices: i64, months: i64) -> Res<()> {
        if !(1..=self.num("max_devices")).contains(&devices) || !(1..=12).contains(&months) { return Err("Такого тарифа нет".into()); }
        Ok(())
    }
    /// Новая заявка. Сумма отличается от других открытых на копейки, чтобы перевод было легко узнать.
    pub fn order(&mut self, id: i64, devices: i64, months: i64) -> Res<Payment> {
        self.check_order(devices, months)?;
        self.tx(|d| {
            let u = d.user(id)?;
            if u.free { return Err("У вас бессрочный доступ, платить не нужно".into()); }
            if u.until > now() && devices < u.devices { return Err(format!("Пока подписка действует, устройств можно оставить столько же ({}) или добавить. Меньше — после окончания срока", u.devices)); }
            if d.c.query_row("SELECT EXISTS(SELECT 1 FROM payments WHERE user=? AND status='claimed')", [id], |r| r.get(0)).map_err(e)? { return Err("Прошлая оплата ещё проверяется. Дождитесь ответа".into()); }
            d.run("UPDATE payments SET status='cancelled' WHERE user=? AND status='new'", [id])?;
            let total = d.price(devices) * months;
            let from = u.balance.clamp(0, total);
            let mut amount = total - from;
            // Не хватает меньше рубля — прощаем: не заставлять же переводить копейки.
            if amount > 0 && amount < 100 && from > 0 { amount = 0; }
            // Остаток меньше 100 ₽ не дробим: полностью оплаченное с баланса идёт без перевода.
            if amount > 0 {
                let mut s = d.c.prepare("SELECT amount FROM payments WHERE status IN('new','claimed')").map_err(e)?;
                let busy: Vec<i64> = s.query_map([], |r| r.get(0)).map_err(e)?.collect::<Result<_, _>>().map_err(e)?;
                let start = u16::from_be_bytes(lastcall_core::random()) as i64 % 99;
                if let Some(k) = (0..99).map(|i| (start + i) % 99 + 1).find(|k| amount > *k && !busy.contains(&(amount - k))) { amount -= k; }
            }
            d.run("INSERT INTO payments(user,kind,devices,months,amount,from_balance,status,created) VALUES(?,?,?,?,?,?,'new',?)", params![id, if amount > 0 { "sbp" } else { "balance" }, devices, months, amount, from, now()])?;
            d.payment(d.c.last_insert_rowid())
        })
    }
    /// «Я оплатил». Доступ в кредит — один раз до следующей подтверждённой оплаты.
    pub fn claim(&mut self, pid: i64, user: i64) -> Res<Claim> {
        let hours = self.num("credit_hours");
        self.tx(|d| {
            let p = d.payment(pid)?;
            if p.user != user { return Err("Это не ваша заявка".into()); }
            match p.status.as_str() { "new" => {} "claimed" => return Err("Уже проверяем вашу оплату".into()), "confirmed" => return Err("Оплата уже подтверждена".into()), _ => return Err("Заявка устарела, создайте новую".into()) }
            let u = d.user(user)?;
            if u.balance < p.from_balance { return Err("Баланс изменился, создайте заявку заново".into()); }
            if p.from_balance > 0 { d.balance(user, -p.from_balance, &format!("оплата №{pid}"))?; }
            let end = now() + hours * 3600;
            let r = if u.until >= end { Claim::Wait("active") } else if hours <= 0 { Claim::Wait("off") } else if u.credit_used { Claim::Wait("used") } else {
                d.run("UPDATE users SET credit_used=1, credit_until=? WHERE id=?", [end, user])?;
                Claim::Credit(end)
            };
            d.run("UPDATE payments SET status='claimed', claimed=?, credit=? WHERE id=?", params![now(), matches!(r, Claim::Credit(_)), pid])?;
            Ok(r)
        })
    }
    /// Подтверждает оплату. Повторный вызов ничего не меняет.
    pub fn confirm(&mut self, pid: i64) -> Res<Confirmed> {
        self.tx(|d| {
            let p = d.payment(pid)?;
            if p.status == "confirmed" { return Ok(Confirmed { already: true, user: d.user(p.user)?, ..Default::default() }); }
            let paid_from_balance = p.status == "new" && p.kind == "balance";
            if p.status != "claimed" && !paid_from_balance { return Err("Заявка уже закрыта".into()); }
            if paid_from_balance {
                if d.user(p.user)?.balance < p.from_balance { return Err("На балансе не хватает денег".into()); }
                d.balance(p.user, -p.from_balance, &format!("оплата №{pid}"))?;
            }
            d.apply(&p)
        })
    }
    /// С какого момента пойдёт новый срок, если подписка ещё действует.
    /// Остаток пересчитывается по цене: больше устройств — меньше дней.
    fn rest(&self, u: &User, devices: i64) -> i64 { let t = now(); t + (u.until - t).max(0) * self.price(u.devices) / self.price(devices).max(1) }
    /// До какого числа будет подписка после такой оплаты (без бонусов).
    pub fn preview(&self, id: i64, devices: i64, months: i64) -> Res<i64> {
        let u = self.user(id)?;
        Ok(add_months(if u.until > now() { self.rest(&u, devices) } else { now() }, months))
    }
    fn apply(&self, p: &Payment) -> Res<Confirmed> {
        let t = now();
        let u = self.user(p.user)?;
        let first = !self.paid_ever(u.id);
        let start = if u.until > t { self.rest(&u, p.devices) } else if p.credit { t - (t.min(u.credit_until) - p.claimed.max(u.until)).max(0) } else { t };
        let mut until = add_months(start, p.months);
        let mut out = Confirmed::default();
        // Бонусы — только за первую оплату деньгами.
        let bonus = first && p.amount > 0 && u.ref_by != 0 && self.num("ref_on") == 1 && self.user(u.ref_by).is_ok();
        if bonus {
            out.bonus_days = self.num("ref_days").max(0);
            until += out.bonus_days * DAY;
            out.inviter_days = self.gift_days(u.ref_by, self.num("ref_inviter_days"))?;
            self.run("UPDATE payments SET gift=? WHERE id=?", [out.inviter_days, p.id])?;
            out.inviter = Some(self.user(u.ref_by)?);
        }
        self.run("UPDATE users SET until=?, devices=?, credit_used=0, credit_until=0 WHERE id=?", [until, p.devices, u.id])?;
        self.fit_devices(u.id, p.devices)?;
        self.run("UPDATE payments SET status='confirmed', decided=?, added=?, bonus=? WHERE id=?", params![t, until - start, bonus, p.id])?;
        out.user = self.user(u.id)?;
        Ok(out)
    }
    /// Дни пригласившему: продлевают подписку (с сегодняшнего дня, если она кончилась). Возвращает, сколько добавлено.
    fn gift_days(&self, id: i64, days: i64) -> Res<i64> {
        let u = self.user(id)?;
        if u.free || days == 0 { return Ok(0); }
        let until = if days > 0 { u.until.max(now()) + days * DAY } else { (u.until + days * DAY).max(now().min(u.until)) };
        self.run("UPDATE users SET until=? WHERE id=?", [until, id])?;
        Ok(days)
    }
    /// «Не пришло»: доступ в кредит закрывается, списанное с баланса возвращается.
    pub fn reject(&mut self, pid: i64) -> Res<User> {
        self.tx(|d| {
            let p = d.payment(pid)?;
            if p.status != "claimed" { return Err("Заявка уже закрыта".into()); }
            d.run("UPDATE payments SET status='rejected', decided=? WHERE id=?", [now(), pid])?;
            if p.credit { d.run("UPDATE users SET credit_until=0 WHERE id=?", [p.user])?; }
            if p.from_balance > 0 { d.balance(p.user, p.from_balance, &format!("возврат, №{pid}"))?; }
            d.user(p.user)
        })
    }
    pub fn cancel(&self, pid: i64, user: i64) -> Res<()> { self.run("UPDATE payments SET status='cancelled' WHERE id=? AND user=? AND status='new'", [pid, user]).map(|_| ()) }
    pub fn cash(&mut self, id: i64, devices: i64, months: i64) -> Res<Confirmed> {
        if !(1..=20).contains(&devices) || !(1..=36).contains(&months) { return Err("Проверьте срок и число устройств".into()); }
        self.tx(|d| {
            d.user(id)?;
            d.run("INSERT INTO payments(user,kind,devices,months,amount,status,created,claimed) VALUES(?,'cash',?,?,?,'claimed',?,?)", params![id, devices, months, d.price(devices) * months, now(), now()])?;
            d.apply(&d.payment(d.c.last_insert_rowid())?)
        })
    }
    /// Возврат на баланс: срок сокращается, бонус пригласившему отменяется.
    pub fn refund(&mut self, pid: i64) -> Res<User> {
        self.tx(|d| {
            let p = d.payment(pid)?;
            if p.status != "confirmed" { return Err("Вернуть можно только подтверждённую оплату".into()); }
            let u = d.user(p.user)?;
            d.run("UPDATE users SET until=? WHERE id=?", [(u.until - p.added).max(now()), u.id])?;
            d.balance(u.id, p.amount + p.from_balance, &format!("возврат, №{pid}"))?;
            if p.bonus && d.user(u.ref_by).is_ok() { let g: i64 = d.c.query_row("SELECT gift FROM payments WHERE id=?", [pid], |r| r.get(0)).unwrap_or(0); d.gift_days(u.ref_by, -g)?; }
            d.run("UPDATE payments SET status='refunded', decided=? WHERE id=?", [now(), pid])?;
            d.user(u.id)
        })
    }
    /// Закрывает неоплаченные заявки старше двух суток.
    pub fn sweep(&self) -> Res<()> { self.run("UPDATE payments SET status='cancelled' WHERE status='new' AND created<?", [now() - 2 * DAY]).map(|_| ()) }
    /// Заявки, о которых пора напомнить владельцу: через 6 и 20 часов.
    pub fn nagging(&self) -> Res<Vec<Payment>> {
        let mut v = vec![];
        for p in self.payments(Some("claimed"), 200)? {
            let stage = match now() - p.claimed { x if x > 20 * 3600 => 2, x if x > 6 * 3600 => 1, _ => 0 };
            if self.run("UPDATE payments SET nagged=? WHERE id=? AND nagged<?", [stage, p.id, stage])? > 0 { v.push(p); }
        }
        Ok(v)
    }
    /// Кому пора напомнить о сроке: (клиент, осталось дней; -1 — уже закончился).
    pub fn reminders(&self) -> Res<Vec<(User, i64)>> {
        let mut v = vec![];
        for u in self.users()?.into_iter().filter(|u| !u.free && !u.blocked && u.until > 0) {
            let left = u.until - now();
            let (stage, days) = if left < 0 { (3, -1) } else if left < DAY { (2, 1) } else if left < 3 * DAY { (1, 3) } else { continue };
            // Давно ушедших не беспокоим.
            if left < -3 * DAY { continue; }
            let mark = u.until * 4 + stage;
            if u.reminded < mark { self.run("UPDATE users SET reminded=? WHERE id=?", [mark, u.id])?; v.push((u, days)); }
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Db { let d = Db::open(":memory:").unwrap(); d.set("public_key", &"ab".repeat(32)).unwrap(); d }
    fn near(a: i64, b: i64) -> bool { (a - b).abs() < 5 }
    fn hi(t: &str, hw: &str) -> Hello { Hello { token: t.into(), hw: hw.into(), ..Default::default() } }

    #[test]
    fn price_and_unique_amounts() {
        let mut d = db();
        assert_eq!((d.price(1), d.price(2), d.price(3)), (25000, 35000, 45000));
        let mut seen = vec![];
        for i in 0..40 {
            let u = d.add_user("x", 100 + i, false, 0).unwrap();
            let p = d.order(u.id, 1, 1).unwrap();
            assert!((24901..25000).contains(&p.amount) && !seen.contains(&p.amount));
            seen.push(p.amount);
        }
        let u = d.add_user("y", 1, false, 0).unwrap();
        assert!(d.order(u.id, 6, 1).is_err() && d.order(u.id, 0, 1).is_err() && d.order(u.id, 1, 13).is_err() && d.order(u.id, 1, -1).is_err());
    }
    #[test]
    fn credit_cannot_be_repeated() {
        let mut d = db();
        let u = d.add_user("a", 1, false, 0).unwrap();
        let p = d.order(u.id, 1, 1).unwrap();
        assert!(d.claim(p.id, 999).is_err());
        assert!(matches!(d.claim(p.id, u.id).unwrap(), Claim::Credit(t) if near(t, now() + DAY)));
        assert!(d.user(u.id).unwrap().active());
        assert!(d.claim(p.id, u.id).is_err());
        assert!(d.order(u.id, 1, 1).is_err(), "пока заявка проверяется, новую создать нельзя");
        assert!(!d.reject(p.id).unwrap().active());
        assert!(d.confirm(p.id).is_err() && d.reject(p.id).is_err());
        // Повторная попытка: доступа до подтверждения нет.
        let p = d.order(u.id, 1, 1).unwrap();
        assert_eq!(d.claim(p.id, u.id).unwrap(), Claim::Wait("used"));
        assert!(!d.user(u.id).unwrap().active());
        let c = d.confirm(p.id).unwrap();
        assert!(near(c.user.until, add_months(now(), 1)) && !c.user.credit_used);
        assert!(d.confirm(p.id).unwrap().already);
        assert!(near(d.user(u.id).unwrap().until, add_months(now(), 1)));
    }
    #[test]
    fn credit_time_counts_as_paid() {
        let mut d = db();
        let u = d.add_user("a", 1, false, 0).unwrap();
        let p = d.order(u.id, 1, 1).unwrap();
        d.claim(p.id, u.id).unwrap();
        // Подтверждение через 5 суток: пользовался сутки, их и вычитаем.
        let t = now();
        d.run("UPDATE payments SET claimed=?", [t - 5 * DAY]).unwrap();
        d.run("UPDATE users SET credit_until=?", [t - 4 * DAY]).unwrap();
        assert!(near(d.confirm(p.id).unwrap().user.until, add_months(t - DAY, 1)));
    }
    #[test]
    fn hardware_blocks_second_account() {
        let mut d = db();
        let a = d.add_user("a", 1, false, 0).unwrap();
        let b = d.add_user("b", 2, false, 0).unwrap();
        d.trial(a.id).unwrap();
        assert!(d.trial(a.id).is_err());
        d.trial(b.id).unwrap();
        let (ta, tb) = (d.devices(a.id).unwrap()[0].clone(), d.devices(b.id).unwrap()[0].clone());
        assert!(d.hello(&[1; 32], &hi(&ta.token, "phone")).is_ok());
        assert_eq!(d.hello(&[2; 32], &hi(&tb.token, "phone")).err(), Some("trial_used"));
        assert_eq!(d.hello(&[3; 32], &hi(&ta.token, "phone")).err(), Some("other_phone"));
        assert_eq!(d.hello(&[3; 32], &hi("нет", "phone")).err(), Some("unknown"));
        d.cash(b.id, 1, 1).unwrap();
        assert!(d.hello(&[2; 32], &hi(&tb.token, "phone")).is_ok(), "после оплаты телефон работает");
        d.reset_device(ta.id, false).unwrap();
        assert!(d.reset_device(ta.id, false).is_err());
        assert_eq!(d.hello(&[1; 32], &hi(&ta.token, "phone")).err(), Some("unknown"));
        assert!(!d.still_allowed(ta.id, &[1; 32]) && d.still_allowed(tb.id, &[2; 32]));
        d.edit_user(b.id, None, None, None, Some(true)).unwrap();
        assert!(!d.still_allowed(tb.id, &[2; 32]));
    }
    #[test]
    fn referral_only_after_first_money() {
        let mut d = db();
        let a = d.add_user("a", 1, false, 0).unwrap();
        let b = d.add_user("b", 2, false, a.id).unwrap();
        assert_eq!(d.user(a.id).unwrap().balance, 0);
        let c = d.cash(b.id, 1, 1).unwrap();
        assert!(near(c.user.until, add_months(now(), 1) + 3 * DAY));
        // Пригласившему — дни, а не деньги; подписки не было, так что считаем от сегодня.
        assert!(near(d.user(a.id).unwrap().until, now() + 7 * DAY) && d.user(a.id).unwrap().balance == 0);
        assert!(d.cash(b.id, 1, 1).unwrap().inviter.is_none());
        assert!(near(d.user(a.id).unwrap().until, now() + 7 * DAY) && d.invited(a.id) == (1, 1));
        let first = d.payments(None, 10).unwrap().last().unwrap().id;
        let u = d.refund(first).unwrap();
        assert_eq!(u.balance, 25000);
        assert!(d.user(a.id).unwrap().until <= now() + 5);
        assert!(d.refund(first).is_err());
        // Баланса хватает на месяц: без перевода и подтверждения.
        let p = d.order(b.id, 1, 1).unwrap();
        assert_eq!((p.amount, p.kind.as_str()), (0, "balance"));
        d.confirm(p.id).unwrap();
        assert_eq!(d.user(b.id).unwrap().balance, 0);
    }
    #[test]
    fn forgives_less_than_a_ruble() {
        let mut d = db();
        let u = d.add_user("a", 1, false, 0).unwrap();
        d.balance(u.id, 24950, "тест").unwrap();
        let p = d.order(u.id, 1, 1).unwrap();
        assert_eq!((p.amount, p.from_balance, p.kind.as_str()), (0, 24950, "balance"));
        d.confirm(p.id).unwrap();
        assert!(d.user(u.id).unwrap().balance == 0 && near(d.user(u.id).unwrap().until, add_months(now(), 1)));
        d.balance(u.id, 24800, "тест").unwrap();
        assert_eq!(d.order(u.id, 1, 1).unwrap().from_balance, 24800);
        assert!(d.order(u.id, 1, 1).unwrap().amount > 0);
    }
    #[test]
    fn no_shrinking_while_active() {
        let mut d = db();
        let u = d.add_user("a", 1, false, 0).unwrap();
        d.cash(u.id, 2, 1).unwrap();
        assert!(d.order(u.id, 1, 1).is_err());
        let p = d.order(u.id, 2, 1).unwrap();
        let want = d.preview(u.id, 2, 1).unwrap();
        d.claim(p.id, u.id).unwrap();
        let c = d.confirm(p.id).unwrap();
        assert!(near(c.user.until, want) && c.user.devices == 2);
        assert!(near(want, add_months(add_months(now(), 1), 1)));
    }
    #[test]
    fn devices_change_converts_rest() {
        let mut d = db();
        let u = d.add_user("a", 1, false, 0).unwrap();
        d.run("UPDATE users SET until=?", [now() + 35 * DAY]).unwrap();
        let c = d.cash(u.id, 2, 1).unwrap();
        assert!(near(c.user.until, add_months(now() + 25 * DAY, 1)), "35 дней по 250 = 25 дней по 350");
        assert_eq!(d.devices(u.id).unwrap().len(), 2);
        let l = d.devices(u.id).unwrap();
        d.set_devices(u.id, 1).unwrap();
        assert_eq!(d.hello(&[1; 32], &hi(&l[1].token, "")).err(), Some("limit"));
    }
    #[test]
    fn free_users_and_attach() {
        let mut d = db();
        let m = d.add_user("Мама", 0, true, 0).unwrap();
        assert!(m.active() && m.access_until() == 0 && d.order(m.id, 1, 1).is_err());
        let code = d.code(m.id).unwrap();
        d.add_user("пустой", 7, false, 0).unwrap();
        assert_eq!(d.attach(&code, 7).unwrap().id, m.id);
        assert!(d.attach(&code, 8).is_err());
        assert_eq!(d.users().unwrap().len(), 1);
        assert!(d.reminders().unwrap().is_empty());
        let c = d.add_user("Сосед", 0, false, 0).unwrap();
        d.run("UPDATE users SET until=? WHERE id=?", [now() + 2 * DAY, c.id]).unwrap();
        assert_eq!(d.reminders().unwrap().len(), 1);
        assert!(d.reminders().unwrap().is_empty());
    }
}
