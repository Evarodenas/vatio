//! Public files of OMIE, the Iberian electricity market operator
//! (<https://www.omie.es/en/file-access-list>). No credentials are needed.
//!
//! Four files are used, laid out as OMIE's "Modelo de ficheros" (v1.38) describes:
//! `curva_pbc_uof` (every bid by unit, offered and matched) and `cab` (unit names and
//! countries), both a month per zip and 90 days late; `marginalpdbc`
//! (prices) and `capacidad_inter_pbc` (interconnectors), one small file per day.

use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
    time::Duration,
};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    redata, text,
};

pub const DEFAULT_BASE_URL: &str = "https://www.omie.es";
pub const SOURCE_NAME: &str = "OMIE (operador del mercado ibérico de energía)";

pub fn file_url(base: Option<&str>, folder: &str, name: &str) -> String {
    let base = base.unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
    format!("{base}/en/file-download?parents={folder}&filename={name}")
}

/// Download a file. `None` when OMIE does not have it.
pub async fn download(url: &str) -> Result<Option<Vec<u8>>> {
    let host = redata::redact(url)
        .split("://")
        .last()
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default()
        .to_owned();
    let network = |e: reqwest::Error| Error::Network {
        host: host.clone(),
        message: if e.is_timeout() {
            "request timed out".to_owned()
        } else {
            text::clip(&e.without_url().to_string())
        },
    };
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::builder()
        .user_agent(concat!("vatio/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        // A month of bids is about 110 MB: allow a slow line, but not a stalled one.
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(Error::internal)?;
    let response = http.get(url).send().await.map_err(network)?;
    let status = response.status();
    if status.as_u16() == 404 {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(Error::Upstream {
            status: Some(status.as_u16()),
            message: format!("OMIE answered HTTP {status}"),
        });
    }
    Ok(Some(response.bytes().await.map_err(network)?.to_vec()))
}

fn unreadable(what: &str) -> Error {
    Error::Upstream {
        status: Some(200),
        message: format!("OMIE's {what} is not in the format this version reads"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Sale,
    Purchase,
}

/// A bid accepted only in part. Volumes in tenths of a MW, price in cents per MWh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartBid {
    pub period: u16,
    pub unit: String,
    pub side: Side,
    pub cents: i64,
    pub offered: i64,
    pub matched: i64,
    /// Part of a complex order, which can also depend on recovering a fixed cost.
    pub complex: bool,
}

/// A unit's published description and the country it bids in (1 Spain, 2 Portugal).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub name: String,
    pub country: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BidDay {
    pub bids: Vec<PartBid>,
    pub units: BTreeMap<String, Unit>,
}

/// The files of a monthly zip by day, newest version of each.
fn each_day(zip: &[u8], what: &str, mut read: impl FnMut(Date, &[u8]) -> Result<()>) -> Result<()> {
    let bad = || unreadable(what);
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(|_| bad())?;
    // Names end in `_YYYYMMDD.version`.
    let mut newest: BTreeMap<Date, (u32, usize)> = BTreeMap::new();
    for index in 0..archive.len() {
        let Some(Ok(name)) = archive.name_for_index(index) else {
            continue;
        };
        let Some((stem, version)) = name.rsplit_once('.') else {
            continue;
        };
        let digits = stem.rsplit('_').next().unwrap_or_default();
        let (Ok(day), Ok(version)) = (Date::strptime("%Y%m%d", digits), version.parse()) else {
            continue;
        };
        let entry = newest.entry(day).or_insert((version, index));
        *entry = (*entry).max((version, index));
    }
    if newest.is_empty() {
        return Err(bad());
    }
    let mut bytes = Vec::new();
    for (day, (_, index)) in newest {
        bytes.clear();
        let mut file = archive.by_index(index).map_err(|_| bad())?;
        file.read_to_end(&mut bytes).map_err(|_| bad())?;
        read(day, &bytes)?;
    }
    Ok(())
}

/// Every part-matched bid of a month, with the units that made them.
pub fn read_month(curves: &[u8], headers: &[u8]) -> Result<BTreeMap<Date, BidDay>> {
    let mut days = BTreeMap::new();
    each_day(curves, "bid file", |day, bytes| {
        let bids = part_bids(bytes)?;
        days.insert(
            day,
            BidDay {
                bids,
                units: BTreeMap::new(),
            },
        );
        Ok(())
    })?;
    each_day(headers, "unit file", |day, bytes| {
        if let Some(entry) = days.get_mut(&day) {
            let mut units = units(bytes);
            units.retain(|code, _| entry.bids.iter().any(|b| b.unit == *code));
            entry.units = units;
        }
        Ok(())
    })?;
    Ok(days)
}

/// A decimal in Spanish notation (`1.500,00`) as an integer count of its last
/// `places`th decimal.
fn fixed(field: &[u8], places: usize) -> Option<i64> {
    let (mut value, mut decimals, mut negative, mut digits) = (0i64, None, false, 0);
    for &c in field.trim_ascii() {
        match c {
            b'-' if digits == 0 => negative = true,
            b'.' => {}
            b',' if decimals.is_none() => decimals = Some(0),
            b'0'..=b'9' => {
                digits += 1;
                value = value.checked_mul(10)?.checked_add(i64::from(c - b'0'))?;
                decimals = decimals.map(|n| n + 1);
            }
            _ => return None,
        }
    }
    let missing = places.checked_sub(decimals.unwrap_or(0))?;
    let value = value.checked_mul(10i64.checked_pow(missing as u32)?)?;
    (digits > 0).then_some(if negative { -value } else { value })
}

/// `H21Q3` as the 83rd quarter-hour of the day.
fn period(field: &[u8]) -> Option<u16> {
    let (hour, quarter) = std::str::from_utf8(field)
        .ok()?
        .strip_prefix('H')?
        .split_once('Q')?;
    let (hour, quarter): (u16, u16) = (hour.parse().ok()?, quarter.parse().ok()?);
    ((1..=25).contains(&hour) && (1..=4).contains(&quarter)).then(|| (hour - 1) * 4 + quarter)
}

/// The bids that set prices in Spain can only be ones accepted in part: a bid accepted
/// or refused whole did not have to be exactly at the price.
fn part_bids(bytes: &[u8]) -> Result<Vec<PartBid>> {
    let bad = || unreadable("bid file");
    // Simple bids: (offered, matched) by period, unit, side and price.
    type Bid<'a> = (u16, &'a [u8], Side, i64);
    let mut simple: HashMap<Bid, (i64, i64)> = HashMap::new();
    // Complex orders: the steps offered, and one matched total for all of them.
    type Order = (Vec<(i64, i64)>, i64);
    let mut complex: HashMap<(u16, &[u8], Side), Order> = HashMap::new();
    let mut rows = 0;
    for line in bytes.split(|&b| b == b'\n') {
        let fields: Vec<&[u8]> = line.split(|&b| b == b';').collect();
        if fields.len() < 9 || !fields[0].starts_with(b"H") {
            continue;
        }
        rows += 1;
        // Blocks are accepted at a ratio of their own and do not set the price;
        // rows marked PT belong to the Portuguese side of a split market.
        let is_complex = match fields[8] {
            b"S" => false,
            b"C02" => true,
            _ => continue,
        };
        if fields[2] == b"PT" {
            continue;
        }
        let at = period(fields[0]).ok_or_else(bad)?;
        let side = match fields[4] {
            b"V" => Side::Sale,
            b"C" => Side::Purchase,
            _ => return Err(bad()),
        };
        let volume = fixed(fields[5], 1).ok_or_else(bad)?;
        let cents = fixed(fields[6], 2).ok_or_else(bad)?;
        let matched = match fields[7] {
            b"C" => true,
            b"O" => false,
            _ => return Err(bad()),
        };
        if is_complex {
            let order = complex.entry((at, fields[3], side)).or_default();
            if matched {
                order.1 += volume;
            } else {
                order.0.push((cents, volume));
            }
        } else {
            let bid = simple.entry((at, fields[3], side, cents)).or_default();
            if matched {
                bid.1 += volume;
            } else {
                bid.0 += volume;
            }
        }
    }
    if rows == 0 {
        return Err(bad());
    }

    let code = |unit: &[u8]| text::clip(&String::from_utf8_lossy(unit));
    let mut out = Vec::new();
    for ((period, unit, side, cents), (offered, matched)) in simple {
        if matched > 0 && offered - matched > 0 {
            out.push(PartBid {
                period,
                unit: code(unit),
                side,
                cents,
                offered,
                matched,
                complex: false,
            });
        }
    }
    for ((period, unit, side), (mut steps, mut left)) in complex {
        // The best steps are filled first; the one the total ends inside is the part-matched one.
        steps.sort_by_key(|(cents, _)| if side == Side::Sale { *cents } else { -*cents });
        for same in steps.chunk_by(|a, b| a.0 == b.0) {
            let offered: i64 = same.iter().map(|(_, volume)| volume).sum();
            if left <= 0 {
                break;
            }
            if left < offered {
                out.push(PartBid {
                    period,
                    unit: code(unit),
                    side,
                    cents: same[0].0,
                    offered,
                    matched: left,
                    complex: true,
                });
            }
            left -= offered;
        }
    }
    out.sort_by(|a, b| (a.period, -a.matched, &a.unit).cmp(&(b.period, -b.matched, &b.unit)));
    Ok(out)
}

/// Unit descriptions from a bid header file (fixed-width, Latin-1).
fn units(bytes: &[u8]) -> BTreeMap<String, Unit> {
    let latin1 = |field: &[u8]| text::clip(&field.iter().map(|&b| b as char).collect::<String>());
    bytes
        .split(|&b| b == b'\n')
        .filter(|line| line.len() >= 80)
        .map(|line| {
            let country = latin1(&line[78..80]).parse().unwrap_or(0);
            (
                latin1(&line[15..22]),
                Unit {
                    name: latin1(&line[22..52]),
                    country,
                },
            )
        })
        .collect()
}

/// `(Portugal, Spain)` prices in cents per MWh, by period, from a `marginalpdbc` file.
pub fn read_prices(bytes: &[u8]) -> Result<BTreeMap<u16, (i64, i64)>> {
    let mut out = BTreeMap::new();
    for line in String::from_utf8_lossy(bytes).lines() {
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 6 || f[0].parse::<u16>().is_err() {
            continue;
        }
        let cents = |s: &str| {
            s.trim()
                .parse::<f64>()
                .ok()
                .map(|v| (v * 100.0).round() as i64)
        };
        let (Ok(period), Some(pt), Some(es)) = (f[3].parse(), cents(f[4]), cents(f[5])) else {
            return Err(unreadable("price file"));
        };
        out.insert(period, (pt, es));
    }
    if out.is_empty() {
        return Err(unreadable("price file"));
    }
    Ok(out)
}

/// By period, whether the link with France had room left in both directions, which
/// means both sides of it had the same price.
pub fn read_france_open(bytes: &[u8]) -> Result<BTreeMap<u16, bool>> {
    let mut out = BTreeMap::new();
    for line in bytes.split(|&b| b == b'\n') {
        let f: Vec<&[u8]> = line.split(|&b| b == b';').collect();
        // Border 3 is France.
        if f.len() < 9 || f[2] != b"3" {
            continue;
        }
        let free = |field| fixed(field, 1).map(|v| v.abs() >= 10);
        let (Some(at), Some(import), Some(export)) = (period(f[0]), free(f[5]), free(f[8])) else {
            return Err(unreadable("interconnector file"));
        };
        out.insert(at, import && export);
    }
    if out.is_empty() {
        return Err(unreadable("interconnector file"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spanish_decimals_are_read_exactly() {
        assert_eq!(fixed(b"1.500,00", 2), Some(150_000));
        assert_eq!(fixed(b"-5,1", 2), Some(-510));
        assert_eq!(fixed(b"-0,50", 2), Some(-50));
        assert_eq!(fixed(b"273,6", 1), Some(2736));
        assert_eq!(fixed(b"0", 1), Some(0));
        for bad in [&b""[..], b"-", b"1,234", b"x"] {
            assert_eq!(fixed(bad, 2), None);
        }
    }

    #[test]
    fn periods_run_through_the_25_hour_day() {
        assert_eq!(period(b"H1Q1"), Some(1));
        assert_eq!(period(b"H25Q4"), Some(100));
        for bad in [&b"H0Q1"[..], b"H1Q5", b"1", b"H26Q1"] {
            assert_eq!(period(bad), None);
        }
    }

    fn rows(rows: &[&str]) -> Vec<PartBid> {
        let text: String = rows
            .iter()
            .map(|r| format!("H1Q1;05/08/2026;{r};\r\n"))
            .collect();
        part_bids(text.as_bytes()).unwrap()
    }

    #[test]
    fn only_bids_accepted_in_part_are_kept() {
        let found = rows(&[
            "MI;WHOLE;V;10,0;50,00;O;S",
            "MI;WHOLE;V;10,0;50,00;C;S",
            "MI;REFUSED;V;10,0;70,00;O;S",
            "MI;PART;V;10,0;60,00;O;S",
            "MI;PART;V;5,0;60,00;O;S",
            "MI;PART;V;12,5;60,00;C;S",
            // The Portuguese half of a split market has a price of its own.
            "PT;THERE;V;10,0;40,00;O;S",
            "PT;THERE;V;1,0;40,00;C;S",
        ]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (
                found[0].unit.as_str(),
                found[0].cents,
                found[0].offered,
                found[0].matched
            ),
            ("PART", 6000, 150, 125)
        );
    }

    #[test]
    fn a_complex_order_fills_its_cheapest_steps_first() {
        let order = [
            "MI;GAS;V;30,0;90,00;O;C02",
            "MI;GAS;V;100,0;1,00;O;C02",
            "MI;GAS;V;20,0;80,00;O;C02",
        ];
        let with = |total: &str| rows(&[&order[..], &[total]].concat());
        let found = with("MI;GAS;V;110,0;80,00;C;C02");
        assert_eq!(
            (
                found[0].cents,
                found[0].offered,
                found[0].matched,
                found[0].complex
            ),
            (8000, 200, 100, true)
        );
        // Ending exactly between two steps, no step is part-matched.
        assert!(with("MI;GAS;V;120,0;80,00;C;C02").is_empty());
    }
}
