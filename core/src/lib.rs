//! Общее ядро LastCall: протокол, шифрование, TURN, распределение по каналам, цикл обмена.
pub mod engine;
pub mod link;
pub mod noise;
pub mod sched;
pub mod sys;
pub mod turn;
pub mod wire;
pub mod sfu;
pub mod signal;
pub mod vk;

/// Подробный журнал для проверок на настоящем VK: включается переменной LASTCALL_TRACE.
pub fn tracing() -> bool { static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *ON.get_or_init(|| std::env::var_os("LASTCALL_TRACE").is_some()) }
#[macro_export]
macro_rules! trace { ($($a:tt)*) => { if $crate::tracing() { eprintln!("[trace] {}", format!($($a)*)); } } }

/// SHA-256 в шестнадцатеричном виде.
pub fn sha256(data: &[u8]) -> String { hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref()) }

pub fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("system random");
    b
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}
pub fn uuid4() -> String {
    let mut b: [u8; 16] = random();
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
