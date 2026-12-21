//! Распределение пакетов по каналам.
//!
//! VK пропускает через одно выделение TURN ограниченный поток и лишнее отбрасывает. Поэтому каждый канал
//! отправляет со своей скоростью, а очередь стоит у нас: пакет уходит в тот канал, который освободился.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const START: f64 = 1_400_000.0 / 8.0;
const MIN: f64 = 160_000.0 / 8.0;
const MAX: f64 = 40_000_000.0 / 8.0;
const BURST: Duration = Duration::from_millis(5);
const WINDOW: Duration = Duration::from_millis(200);

/// Скорость и потери одного канала. Байты в секунду.
pub struct Pace {
    pub rate: f64,
    pub srtt: f64,
    next: Instant,
    seq: u16,
    top: Option<u16>,
    got: u16,
    win_at: Instant,
    win_sent: u32,
    win_got: u32,
    win_bytes: u32,
    hold: Instant,
    ceiling: f64,
    pub unanswered: u32,
}
impl Pace {
    pub fn new(now: Instant, rate: Option<f64>) -> Self {
        Pace { rate: rate.unwrap_or(START).clamp(MIN, MAX), srtt: 0.1, next: now, seq: 0, top: None, got: 0, win_at: now, win_sent: 0, win_got: 0, win_bytes: 0, hold: now, ceiling: MAX, unanswered: 0 }
    }
    pub fn ready_at(&self) -> Instant { self.next }
    pub fn ready(&self, now: Instant) -> bool { self.next <= now }
    /// Учитывает отправленный пакет и возвращает его номер в канале.
    pub fn sent(&mut self, now: Instant, bytes: usize) -> u16 {
        let base = self.next.max(now.checked_sub(BURST).unwrap_or(now));
        self.next = base + Duration::from_secs_f64(bytes as f64 / self.rate);
        self.win_bytes += bytes as u32;
        self.unanswered += 1;
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }
    pub fn rtt(&mut self, s: f64) { self.srtt = if self.srtt == 0.1 { s } else { self.srtt * 0.8 + s * 0.2 }; }
    /// Отчёт получателя: старший номер и сколько всего пришло (по модулю 2^16).
    pub fn feedback(&mut self, now: Instant, top: u16, got: u16) {
        self.unanswered = 0;
        let Some(prev) = self.top else { (self.top, self.got, self.win_at) = (Some(top), got, now); self.win_bytes = 0; return };
        let step = top.wrapping_sub(prev);
        if step > 0x8000 { return; }
        let g = got.wrapping_sub(self.got);
        if g > 0x8000 { return; }
        self.top = Some(top);
        self.got = got;
        self.win_sent += step as u32;
        self.win_got += g as u32;
        let dt = now - self.win_at;
        if dt < WINDOW || self.win_sent < 8 { return; }
        let loss = 1.0 - (self.win_got as f64 / self.win_sent as f64).min(1.0);
        let sent = self.win_bytes as f64 / dt.as_secs_f64();
        if dt < WINDOW * 5 {
            if loss > 0.05 {
                // Одиночный всплеск потерь не роняет скорость ниже того, что реально дошло.
                let passed = sent * (1.0 - loss);
                self.rate = passed.max(self.rate * 0.5).min(self.rate * 0.95).clamp(MIN, MAX);
                self.ceiling = self.rate * 1.05;
                self.hold = now + Duration::from_millis(1500);
            } else if loss < 0.02 && sent > self.rate * 0.7 && now > self.hold {
                // Ниже последнего потолка растём быстро, выше — осторожно ищем новый.
                let k = if self.rate < self.ceiling { 1.12 } else { 1.03 };
                self.rate = (self.rate * k).min(MAX);
                if self.rate > self.ceiling { self.ceiling = self.rate; }
            }
        }
        (self.win_at, self.win_sent, self.win_got, self.win_bytes) = (now, 0, 0, 0);
    }
}

/// Очередь сеанса: короткие пакеты (DNS, подтверждения, голос) идут первыми, залежавшиеся выбрасываются.
#[derive(Default)]
pub struct Queue { fast: VecDeque<(Instant, Vec<u8>)>, bulk: VecDeque<(Instant, Vec<u8>)>, bytes: usize, pub dropped: u64 }
const SMALL: usize = crate::wire::BODY + 200;
const LIMIT: usize = 2 << 20;
const STALE: Duration = Duration::from_millis(180);
impl Queue {
    pub fn push(&mut self, now: Instant, p: Vec<u8>) -> Option<Vec<u8>> {
        if self.bytes + p.len() > LIMIT { self.dropped += 1; return Some(p); }
        self.bytes += p.len();
        if p.len() <= SMALL { self.fast.push_back((now, p)) } else { self.bulk.push_back((now, p)) }
        None
    }
    pub fn pop(&mut self, now: Instant, spare: &mut Vec<Vec<u8>>) -> Option<Vec<u8>> {
        for q in [&mut self.fast, &mut self.bulk] {
            while let Some((at, p)) = q.pop_front() {
                self.bytes -= p.len();
                if now.saturating_duration_since(at) > STALE { self.dropped += 1; spare.push(p); continue; }
                return Some(p);
            }
        }
        None
    }
    pub fn is_empty(&self) -> bool { self.fast.is_empty() && self.bulk.is_empty() }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Канал с жёстким ограничителем 2 Мбит/с: скорость должна сойтись к нему с малыми потерями.
    #[test]
    fn converges_to_policer() {
        let t0 = Instant::now();
        let mut p = Pace::new(t0, None);
        let cap = 250_000.0;
        let (mut tokens, mut last, mut top, mut got) = (20_000.0f64, t0, 0u16, 0u16);
        let (mut sent, mut ok) = (0u64, 0u64);
        for ms in 0..30_000u64 {
            let now = t0 + Duration::from_millis(ms);
            tokens = (tokens + (now - last).as_secs_f64() * cap).min(20_000.0);
            last = now;
            while p.ready(now) {
                top = p.sent(now, 1400);
                let count = ms > 10_000;
                sent += count as u64;
                if tokens >= 1400.0 { tokens -= 1400.0; got = got.wrapping_add(1); ok += count as u64; }
            }
            if ms % 40 == 0 { p.feedback(now, top, got); }
        }
        let rate = ok as f64 * 1400.0 / 20.0;
        assert!(rate > cap * 0.85, "{rate}");
        assert!((sent - ok) as f64 / (sent as f64) < 0.05, "{sent} {ok}");
    }
    #[test]
    fn queue_priority_and_age() {
        let t = Instant::now();
        let (mut q, mut s) = (Queue::default(), vec![]);
        q.push(t, vec![1; 1300]);
        q.push(t, vec![2; 60]);
        assert_eq!(q.pop(t, &mut s).unwrap()[0], 2);
        assert!(q.pop(t + Duration::from_secs(1), &mut s).is_none());
        assert_eq!((s.len(), q.dropped, q.bytes), (1, 1, 0));
    }
}
