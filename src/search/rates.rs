//! Currencies typed into Search: "100 usd", "50 jpy to idr", "1jt idr ke
//! sgd", "$20". The rates are ExchangeRate-API's free list, asked for again
//! at most every `EVERY_SECS` while Search is used, and kept in rates.json in
//! the data folder. Only the list is fetched: nothing typed leaves the PC.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Found, Target};
use crate::log;

const URL: &str = "https://open.er-api.com/v6/latest/USD";
/// Twelve hours.
const EVERY_SECS: i64 = 12 * 60 * 60;

struct Table {
    fetched: i64,
    /// Units of each currency for one US dollar.
    rates: HashMap<String, f64>,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);
static LOADED: AtomicBool = AtomicBool::new(false);
static FETCHING: AtomicBool = AtomicBool::new(false);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn file() -> std::path::PathBuf {
    crate::config::data_dir().join("rates.json")
}

fn read(v: &serde_json::Value) -> Option<HashMap<String, f64>> {
    let rates: HashMap<String, f64> = v.get("rates")?.as_object()?.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect();
    (!rates.is_empty()).then_some(rates)
}

/// Loads the kept list once, and asks for a new one when it is 12 hours old.
pub fn warm() {
    if !LOADED.swap(true, Ordering::SeqCst)
        && let Ok(text) = std::fs::read_to_string(file())
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(rates) = read(&v)
    {
        let fetched = v.get("fetched").and_then(serde_json::Value::as_i64).unwrap_or(0);
        *TABLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Table { fetched, rates });
    }
    let fresh = TABLE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|t| now() - t.fetched < EVERY_SECS);
    if fresh || FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::net::spawn("rates", || {
        let got = crate::net::Net::new().and_then(|n| n.json(URL));
        match got {
            Ok(Some(v)) if v.get("result").and_then(serde_json::Value::as_str) == Some("success") => {
                if let Some(rates) = read(&v) {
                    let fetched = now();
                    let kept = serde_json::json!({ "fetched": fetched, "rates": rates });
                    if let Err(e) = std::fs::write(file(), kept.to_string()) {
                        log::debug(&format!("rates not kept: {e}"));
                    }
                    *TABLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Table { fetched, rates });
                }
            }
            Ok(_) => log::debug("rates: no answer"),
            Err(e) => log::debug(&format!("rates failed: {:#010x}", e.code().0)),
        }
        FETCHING.store(false, Ordering::SeqCst);
    });
}

/// Names people type for a currency, beside its three-letter code.
fn named(word: &str) -> Option<&'static str> {
    Some(match word {
        "rp" | "rupiah" => "IDR",
        "$" | "dollar" | "dolar" => "USD",
        "€" | "euro" => "EUR",
        "£" | "pound" => "GBP",
        "¥" | "yen" => "JPY",
        "ringgit" => "MYR",
        "riyal" | "real" => "SAR",
        "won" => "KRW",
        "baht" => "THB",
        "yuan" => "CNY",
        "dirham" => "AED",
        _ => return None,
    })
}

/// A number as written in Indonesia or elsewhere: "1.500" and "1.000.000"
/// are thousands, "1,5" and "3.14" decimals.
pub fn number(t: &str) -> Option<f64> {
    let dots = t.matches('.').count();
    let plain = if t.contains(',') {
        t.replace('.', "").replace(',', ".")
    } else if dots > 1 || (dots == 1 && t.split('.').nth(1).is_some_and(|d| d.len() == 3) && t.split('.').next().is_some_and(|w| w.len() <= 3)) {
        t.replace('.', "")
    } else {
        t.to_string()
    };
    plain.parse().ok()
}

/// What `query` asks: (amount, from, to). `has` says whether a code is on
/// the list. With no "to", rupiah goes to dollars and the rest to rupiah.
pub fn parse(query: &str, has: &dyn Fn(&str) -> bool) -> Option<(f64, String, String)> {
    let q = query.trim().to_lowercase();
    let (symbol, q) = match q.chars().next() {
        Some(c @ ('$' | '€' | '£' | '¥')) => (Some(c.to_string()), q[c.len_utf8()..].trim_start().to_string()),
        _ => (None, q),
    };
    let digits = q.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(q.len());
    if digits == 0 {
        return None;
    }
    let mut amount = number(&q[..digits])?;
    let mut words: Vec<&str> = q[digits..].split_whitespace().collect();
    // "1jt", "500 rb".
    let mut first = words.first().copied().unwrap_or("");
    let glued = q[digits..].trim_start();
    for (suffix, times) in [("ribu", 1e3), ("rb", 1e3), ("k", 1e3), ("juta", 1e6), ("jt", 1e6)] {
        if let Some(rest) = glued.strip_prefix(suffix)
            && (rest.is_empty() || rest.starts_with(' '))
        {
            amount *= times;
            words = rest.split_whitespace().collect();
            first = words.first().copied().unwrap_or("");
            break;
        }
    }
    let code = |w: &str| -> Option<String> {
        named(w).map(str::to_string).or_else(|| {
            let up = w.to_uppercase();
            (up.len() == 3 && up.chars().all(|c| c.is_ascii_alphabetic()) && has(&up)).then_some(up)
        })
    };
    let from = match &symbol {
        Some(s) => named(s)?.to_string(),
        None => {
            let c = code(first)?;
            words.remove(0);
            c
        }
    };
    let words: Vec<&str> = words.into_iter().filter(|w| !matches!(*w, "to" | "in" | "ke" | "=" | "jadi" | "dalam")).collect();
    let to = match words.as_slice() {
        [] => if from == "IDR" { "USD".to_string() } else { "IDR".to_string() },
        [w] => code(w)?,
        _ => return None,
    };
    (to != from && amount.is_finite()).then_some((amount, from, to))
}

/// "1842427.5" as "1,842,428", small amounts with up to 4 decimals.
pub fn grouped(v: f64) -> String {
    if v.abs() < 100.0 {
        return super::calc::shown((v * 10_000.0).round() / 10_000.0);
    }
    let whole = format!("{:.0}", v.abs());
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0.0 { format!("-{out}") } else { out }
}

/// The row for a currency typed into Search, when the list is there.
pub fn answer(query: &str) -> Option<Found> {
    let table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let rates = &table.as_ref()?.rates;
    let (amount, from, to) = parse(query, &|c| rates.contains_key(c))?;
    let value = amount / rates.get(&from)? * rates.get(&to)?;
    let copied = if value.abs() < 100.0 { grouped(value) } else { format!("{value:.0}") };
    Some(Found {
        name: format!("{} {from} = {} {to}", grouped(amount), grouped(value)),
        detail: k!("Copy").into(),
        target: Target::Answer(copied),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(c: &str) -> bool {
        ["USD", "IDR", "JPY", "SGD", "SAR", "EUR"].contains(&c)
    }

    #[test]
    fn amounts_and_currencies_are_read_as_people_type_them() {
        assert_eq!(parse("100 usd", &has), Some((100.0, "USD".into(), "IDR".into())));
        assert_eq!(parse("50 jpy ke idr", &has), Some((50.0, "JPY".into(), "IDR".into())));
        assert_eq!(parse("1jt idr to sgd", &has), Some((1e6, "IDR".into(), "SGD".into())));
        assert_eq!(parse("500 rb rupiah ke riyal", &has), Some((5e5, "IDR".into(), "SAR".into())));
        assert_eq!(parse("$20", &has), Some((20.0, "USD".into(), "IDR".into())));
        assert_eq!(parse("1.500.000 idr", &has), Some((1.5e6, "IDR".into(), "USD".into())));
    }

    #[test]
    fn words_that_are_no_currency_are_left_to_the_rest_of_search() {
        assert_eq!(parse("100", &has), None);
        assert_eq!(parse("2 jam", &has), None);
        assert_eq!(parse("7zip", &has), None);
        assert_eq!(parse("10 usd usd", &has), None);
        assert_eq!(parse("usd", &has), None);
    }

    #[test]
    fn numbers_take_indonesian_and_english_separators() {
        assert_eq!(number("1,5"), Some(1.5));
        assert_eq!(number("3.14"), Some(3.14));
        assert_eq!(number("1.500"), Some(1500.0));
        assert_eq!(number("1.000.000"), Some(1e6));
        assert_eq!(grouped(1_842_427.4), "1,842,427");
        assert_eq!(grouped(70.59981), "70.5998");
    }
}
