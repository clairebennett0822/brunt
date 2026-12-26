//! Dependency-free built-in Bruno / Postman `{{$...}}` dynamic variable generators.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static RNG_STATE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DynamicVar {
    Guid,
    Timestamp,
    IsoTimestamp,
    RandomDateRecent,
    RandomDatePast,
    RandomDateFuture,
    RandomInt,
    RandomBoolean,
    RandomFloat,
    RandomPrice,
    RandomHexColor,
    RandomPort,
    RandomDomainWord,
    RandomDomainName,
    RandomDomainSuffix,
    RandomUrl,
    RandomIp,
    RandomIpv6,
    RandomMacAddress,
    RandomUserAgent,
    RandomFirstName,
    RandomLastName,
    RandomFullName,
    RandomUserName,
    RandomEmail,
    RandomPassword,
    RandomWord,
    RandomWords,
    RandomLoremSentence,
    RandomLoremSlug,
    RandomAlphaNumeric,
    RandomCity,
    RandomCountry,
    RandomCountryCode,
    RandomCompanyName,
    RandomProductName,
    RandomColor,
    RandomFileName,
}

impl DynamicVar {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "$guid" | "$randomUUID" | "$randomUuid" | "$uuid" => Some(Self::Guid),
            "$timestamp" => Some(Self::Timestamp),
            "$isoTimestamp" => Some(Self::IsoTimestamp),
            "$randomDateRecent" => Some(Self::RandomDateRecent),
            "$randomDatePast" => Some(Self::RandomDatePast),
            "$randomDateFuture" => Some(Self::RandomDateFuture),
            "$randomInt" => Some(Self::RandomInt),
            "$randomBoolean" => Some(Self::RandomBoolean),
            "$randomFloat" => Some(Self::RandomFloat),
            "$randomPrice" => Some(Self::RandomPrice),
            "$randomHexColor" => Some(Self::RandomHexColor),
            "$randomPort" => Some(Self::RandomPort),
            "$randomDomainWord" => Some(Self::RandomDomainWord),
            "$randomDomainName" => Some(Self::RandomDomainName),
            "$randomDomainSuffix" => Some(Self::RandomDomainSuffix),
            "$randomUrl" | "$randomURL" => Some(Self::RandomUrl),
            "$randomIP" | "$randomIPV4" | "$randomIPv4" => Some(Self::RandomIp),
            "$randomIPV6" | "$randomIPv6" => Some(Self::RandomIpv6),
            "$randomMACAddress" => Some(Self::RandomMacAddress),
            "$randomUserAgent" => Some(Self::RandomUserAgent),
            "$randomFirstName" => Some(Self::RandomFirstName),
            "$randomLastName" => Some(Self::RandomLastName),
            "$randomFullName" => Some(Self::RandomFullName),
            "$randomUserName" => Some(Self::RandomUserName),
            "$randomEmail" | "$randomExampleEmail" => Some(Self::RandomEmail),
            "$randomPassword" => Some(Self::RandomPassword),
            "$randomWord" | "$randomLoremWord" => Some(Self::RandomWord),
            "$randomWords" | "$randomLoremWords" => Some(Self::RandomWords),
            "$randomLoremSentence" => Some(Self::RandomLoremSentence),
            "$randomLoremSlug" => Some(Self::RandomLoremSlug),
            "$randomAlphaNumeric" => Some(Self::RandomAlphaNumeric),
            "$randomCity" => Some(Self::RandomCity),
            "$randomCountry" => Some(Self::RandomCountry),
            "$randomCountryCode" => Some(Self::RandomCountryCode),
            "$randomCompanyName" => Some(Self::RandomCompanyName),
            "$randomProductName" => Some(Self::RandomProductName),
            "$randomColor" => Some(Self::RandomColor),
            "$randomFileName" => Some(Self::RandomFileName),
            _ => None,
        }
    }
}

/// Returns `true` when `name` is a supported built-in Bruno/Postman dynamic
/// variable (e.g. `$guid`, `$timestamp`, `$isoTimestamp`, `$randomInt`,
/// `$randomDomainWord`).
pub fn is_dynamic_var(name: &str) -> bool {
    DynamicVar::parse(name).is_some()
}

/// Generates a fresh value for a supported built-in dynamic variable, or returns
/// `None` if `name` is not a recognized built-in generator.
pub fn resolve_dynamic_var(name: &str) -> Option<String> {
    let kind = DynamicVar::parse(name)?;
    Some(generate(kind))
}

fn generate(kind: DynamicVar) -> String {
    match kind {
        DynamicVar::Guid => generate_uuid_v4(),
        DynamicVar::Timestamp => now_unix_secs().to_string(),
        DynamicVar::IsoTimestamp => {
            let (secs, millis) = now_unix_secs_and_millis();
            format_iso_utc(secs, millis)
        }
        DynamicVar::RandomDateRecent => {
            let secs = now_unix_secs().saturating_sub(next_u64() % 86_400);
            format_iso_utc(secs, (next_u64() % 1_000) as u32)
        }
        DynamicVar::RandomDatePast => {
            let secs = now_unix_secs().saturating_sub(86_400 + (next_u64() % (365 * 86_400)));
            format_iso_utc(secs, (next_u64() % 1_000) as u32)
        }
        DynamicVar::RandomDateFuture => {
            let secs = now_unix_secs().saturating_add(86_400 + (next_u64() % (365 * 86_400)));
            format_iso_utc(secs, (next_u64() % 1_000) as u32)
        }
        DynamicVar::RandomInt => (next_u64() % 1001).to_string(),
        DynamicVar::RandomBoolean => {
            if next_u64() & 1 == 0 {
                "true".to_owned()
            } else {
                "false".to_owned()
            }
        }
        DynamicVar::RandomFloat => format!("{:.2}", (next_u64() % 100_000) as f64 / 100.0),
        DynamicVar::RandomPrice => format!("{:.2}", 1.0 + (next_u64() % 99_900) as f64 / 100.0),
        DynamicVar::RandomHexColor => format!("#{:06x}", next_u64() & 0x00ff_ffff),
        DynamicVar::RandomPort => (1024 + (next_u64() % 64_512)).to_string(),
        DynamicVar::RandomDomainWord => {
            format!("{}{}", pick(ADJECTIVES), pick(NOUNS))
        }
        DynamicVar::RandomDomainName => {
            format!("{}{}.{}", pick(ADJECTIVES), pick(NOUNS), pick(TLDS))
        }
        DynamicVar::RandomDomainSuffix => pick(TLDS).to_owned(),
        DynamicVar::RandomUrl => {
            format!(
                "https://{}{}.{}/{}",
                pick(ADJECTIVES),
                pick(NOUNS),
                pick(TLDS),
                pick(NOUNS)
            )
        }
        DynamicVar::RandomIp => {
            let n = next_u64();
            format!(
                "10.{}.{}.{}",
                (n & 0xff) as u8,
                ((n >> 8) & 0xff) as u8,
                1 + ((n >> 16) % 254) as u8
            )
        }
        DynamicVar::RandomIpv6 => {
            let a = next_u64();
            let b = next_u64();
            format!(
                "2001:db8:{:04x}:{:04x}:{:04x}:{:04x}:{:04x}:{:04x}",
                (a & 0xffff) as u16,
                ((a >> 16) & 0xffff) as u16,
                ((a >> 32) & 0xffff) as u16,
                ((a >> 48) & 0xffff) as u16,
                (b & 0xffff) as u16,
                ((b >> 16) & 0xffff) as u16,
            )
        }
        DynamicVar::RandomMacAddress => {
            let n = next_u64();
            format!(
                "02:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                (n & 0xff) as u8,
                ((n >> 8) & 0xff) as u8,
                ((n >> 16) & 0xff) as u8,
                ((n >> 24) & 0xff) as u8,
                ((n >> 32) & 0xff) as u8,
            )
        }
        DynamicVar::RandomUserAgent => {
            format!("brunt-load/{}", env!("CARGO_PKG_VERSION"))
        }
        DynamicVar::RandomFirstName => pick(FIRST_NAMES).to_owned(),
        DynamicVar::RandomLastName => pick(LAST_NAMES).to_owned(),
        DynamicVar::RandomFullName => format!("{} {}", pick(FIRST_NAMES), pick(LAST_NAMES)),
        DynamicVar::RandomUserName => {
            format!(
                "{}_{}{}",
                pick(FIRST_NAMES).to_ascii_lowercase(),
                pick(NOUNS),
                next_u64() % 1000
            )
        }
        DynamicVar::RandomEmail => {
            format!(
                "{}.{}{}@example.com",
                pick(FIRST_NAMES).to_ascii_lowercase(),
                pick(LAST_NAMES).to_ascii_lowercase(),
                next_u64() % 1000
            )
        }
        DynamicVar::RandomPassword => {
            const ALPHABET: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            let mut out = String::with_capacity(16);
            for _ in 0..16 {
                out.push(ALPHABET[(next_u64() as usize) % ALPHABET.len()] as char);
            }
            out
        }
        DynamicVar::RandomWord => pick(NOUNS).to_owned(),
        DynamicVar::RandomWords => {
            format!("{} {} {}", pick(ADJECTIVES), pick(NOUNS), pick(NOUNS))
        }
        DynamicVar::RandomLoremSentence => {
            format!(
                "The {} {} updates {} records reliably.",
                pick(ADJECTIVES),
                pick(NOUNS),
                pick(ADJECTIVES)
            )
        }
        DynamicVar::RandomLoremSlug => {
            format!("{}-{}-{}", pick(ADJECTIVES), pick(NOUNS), next_u64() % 100)
        }
        DynamicVar::RandomAlphaNumeric => {
            const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
            (ALNUM[(next_u64() as usize) % ALNUM.len()] as char).to_string()
        }
        DynamicVar::RandomCity => pick(CITIES).to_owned(),
        DynamicVar::RandomCountry => pick(COUNTRIES).to_owned(),
        DynamicVar::RandomCountryCode => pick(COUNTRY_CODES).to_owned(),
        DynamicVar::RandomCompanyName => format!("{} {} Labs", pick(COMPANIES), pick(NOUNS)),
        DynamicVar::RandomProductName => format!("{} {}", pick(ADJECTIVES), pick(PRODUCTS)),
        DynamicVar::RandomColor => pick(COLORS).to_owned(),
        DynamicVar::RandomFileName => {
            format!("{}-{}.{}", pick(NOUNS), next_u64() % 1000, pick(FILE_EXTS))
        }
    }
}

fn next_u64() -> u64 {
    let mut current = RNG_STATE.load(Ordering::Relaxed);
    if current == 0 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        let pid = u64::from(std::process::id());
        let seed = (nanos ^ pid.rotate_left(17) ^ 0x517c_c1b7_2722_0a95) | 1;
        let _ = RNG_STATE.compare_exchange(0, seed, Ordering::Relaxed, Ordering::Relaxed);
        current = RNG_STATE.load(Ordering::Relaxed);
    }
    loop {
        let mut x = current;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let next = x.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1;
        match RNG_STATE.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => current = actual,
        }
    }
}

fn generate_uuid_v4() -> String {
    let hi = next_u64();
    let lo = next_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_le_bytes());
    bytes[8..].copy_from_slice(&lo.to_le_bytes());
    // Set RFC 4122 version 4 and variant 10xx bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_unix_secs_and_millis() -> (u64, u32) {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs(), d.subsec_millis()))
        .unwrap_or((0, 0))
}

fn format_iso_utc(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn pick<'a>(list: &'a [&'a str]) -> &'a str {
    list[(next_u64() as usize) % list.len()]
}

const ADJECTIVES: &[&str] = &[
    "amber", "brisk", "clear", "crisp", "delta", "ember", "fresh", "lunar", "maple", "north",
    "polar", "rapid", "solar", "swift", "vivid", "west",
];
const NOUNS: &[&str] = &[
    "atlas", "beacon", "cedar", "cloud", "comet", "coral", "falcon", "harbor", "horizon", "nexus",
    "orbit", "pulse", "ridge", "river", "signal", "vertex",
];
const TLDS: &[&str] = &["com", "net", "org", "io", "dev"];
const FIRST_NAMES: &[&str] = &[
    "Alex", "Blake", "Casey", "Devon", "Elena", "Jordan", "Morgan", "Quinn", "Riley", "Taylor",
];
const LAST_NAMES: &[&str] = &[
    "Brooks", "Chen", "Diaz", "Foster", "Hayes", "Kim", "Miller", "Patel", "Reed", "Walker",
];
const CITIES: &[&str] = &[
    "Austin", "Berlin", "Denver", "Dublin", "Lisbon", "London", "Seattle", "Tokyo", "Toronto",
    "Zurich",
];
const COUNTRIES: &[&str] = &[
    "Canada",
    "Germany",
    "Ireland",
    "Japan",
    "Portugal",
    "Switzerland",
    "United Kingdom",
    "United States",
];
const COUNTRY_CODES: &[&str] = &["CA", "DE", "IE", "JP", "PT", "CH", "GB", "US"];
const COMPANIES: &[&str] = &[
    "Acme", "Apex", "Helios", "Kestrel", "Lumen", "Meridian", "Nimbus", "Vanguard",
];
const PRODUCTS: &[&str] = &[
    "Gateway", "Monitor", "Node", "Probe", "Relay", "Router", "Sensor", "Tracker",
];
const COLORS: &[&str] = &[
    "amber", "blue", "coral", "emerald", "indigo", "olive", "slate", "teal",
];
const FILE_EXTS: &[&str] = &["json", "txt", "csv", "log", "yml"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_well_formed_dynamic_values_and_rejects_unknown_names() {
        assert!(is_dynamic_var("$guid"));
        assert!(is_dynamic_var("$randomDomainWord"));
        assert!(!is_dynamic_var("$notARealGenerator"));
        assert_eq!(resolve_dynamic_var("$notARealGenerator"), None);

        let uuid = resolve_dynamic_var("$guid").unwrap();
        assert_eq!(uuid.len(), 36, "{uuid}");
        assert_eq!(uuid.as_bytes()[14], b'4', "expected UUID v4: {uuid}");
        assert!(matches!(uuid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        let uuid2 = resolve_dynamic_var("$randomUUID").unwrap();
        assert_ne!(uuid, uuid2);

        let ts: u64 = resolve_dynamic_var("$timestamp").unwrap().parse().unwrap();
        assert!(ts > 1_700_000_000);

        let iso = resolve_dynamic_var("$isoTimestamp").unwrap();
        assert_eq!(iso.len(), 24, "{iso}");
        assert!(iso.ends_with('Z'));

        let int_val: u64 = resolve_dynamic_var("$randomInt").unwrap().parse().unwrap();
        assert!(int_val <= 1000);

        let word = resolve_dynamic_var("$randomDomainWord").unwrap();
        assert!(!word.is_empty());
        assert!(word.chars().all(|c| c.is_ascii_lowercase()));

        let hex = resolve_dynamic_var("$randomHexColor").unwrap();
        assert_eq!(hex.len(), 7);
        assert!(hex.starts_with('#'));
    }
}
