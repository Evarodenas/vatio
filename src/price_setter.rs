//! Who set the wholesale price: the bid at the margin of each quarter-hour of the
//! day-ahead auction, read from the bids OMIE publishes about three months later.
//!
//! In a uniform-price auction the price is set by the bid that was accepted only in
//! part, at exactly that price. OMIE's files show how much of every bid was accepted, so
//! the bid can be looked up instead of modelled.

use std::{collections::BTreeMap, fmt::Write as _};

use anstyle::Style;
use jiff::{Timestamp, ToSpan, civil::Date};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    model::{AREA_PRICES, Dataset, Market, Source, round},
    omie::{self, BidDay, PartBid},
    redata,
    service::Vatio,
    time::{self, LocalTime, ZONE},
};

pub const SCHEMA_PRICE_SETTER: &str = "vatio.price-setter/v1";

const PERIOD_SECS: i64 = 900;
/// The auction moved to quarter-hours, and the files to this layout, on this day.
const FIRST_DAY: Date = jiff::civil::date(2025, 10, 1);
/// OMIE keeps bids confidential this long, then adds them to the month's file day by day.
const EARLIEST_DAYS: i64 = 90;
/// A day still absent after this long is called missing, not late.
const LATEST_DAYS: i64 = 120;
const STORE_VERSION: u32 = 1;
/// How long a month's file that lacks a day is believed before it is fetched again.
const RECHECK_AFTER_SECS: i64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Exactly one bidding unit was at the margin.
    OneBid,
    /// Several units bid the same price and shared the margin; no single one set it.
    SeveralBids,
    /// No simple or complex bid from this side of the French border was accepted in
    /// part. With `shared_with_france`, the price was most likely set beyond it.
    NoBid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Country {
    Spain,
    Portugal,
    /// Morocco, Andorra, or a unit OMIE's unit file does not place.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BidSide {
    Sale,
    Purchase,
}

/// A bid at the margin: made at exactly the final price and accepted only in part.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MarginBid {
    /// OMIE's code for the bidding unit.
    pub unit: String,
    /// OMIE's description of the unit. It is not the name of the company that owns it.
    pub name: Option<String>,
    pub country: Country,
    /// A price can be set by a buyer as well as by a seller.
    pub side: BidSide,
    pub offered_mw: f64,
    pub accepted_mw: f64,
    /// Part of an order that also depends on recovering a fixed cost over the day.
    pub complex: bool,
}

/// One quarter-hour `[start, end)` of the auction.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct SetterInterval {
    pub start: LocalTime,
    pub end: LocalTime,
    /// Spain's day-ahead price as published by OMIE, in euros per megawatt-hour.
    pub eur_per_mwh: f64,
    /// The same price in euros per kilowatt-hour.
    pub eur_per_kwh: f64,
    pub outcome: Outcome,
    /// The bids at the margin, largest accepted volume first.
    pub bids: Vec<MarginBid>,
    /// The link with France had room left both ways, so the two sides had one price and
    /// a French bid, which these files do not show, may have been at the margin too.
    pub shared_with_france: bool,
    /// Portugal had the same price.
    pub shared_with_portugal: bool,
}

/// How many intervals had each outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, JsonSchema)]
pub struct OutcomeCounts {
    #[schemars(with = "i64", range(min = 0))]
    pub one_bid: u32,
    #[schemars(with = "i64", range(min = 0))]
    pub several_bids: u32,
    #[schemars(with = "i64", range(min = 0))]
    pub no_bid: u32,
}

/// Who set the wholesale price in each quarter-hour of a day.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PriceSetter {
    /// Always `vatio.price-setter/v1`.
    #[schemars(extend("const" = SCHEMA_PRICE_SETTER))]
    pub schema: &'static str,
    /// Always `spot`: the day-ahead wholesale market.
    #[schemars(extend("const" = "spot"))]
    pub market: Market,
    /// Always `peninsula`: prices are those of the mainland (peninsular) system.
    #[schemars(extend("const" = AREA_PRICES))]
    pub area: &'static str,
    /// Calendar day, `YYYY-MM-DD`.
    pub day: String,
    /// Always `Europe/Madrid`.
    #[schemars(extend("const" = "Europe/Madrid"))]
    pub timezone: &'static str,
    /// How many of `intervals` had each outcome.
    pub counts: OutcomeCounts,
    /// Every quarter-hour of the day, or only the one asked for: two of them when the
    /// clocks go back and that time happens twice.
    pub intervals: Vec<SetterInterval>,
    /// Things that limited the answer, in plain words. Empty when nothing did.
    pub warnings: Vec<String>,
    /// OMIE's files. They do not say when they were last updated.
    pub sources: Vec<Source>,
}

/// What is kept of a month of bids: a few MB of zip become a small JSON file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Month {
    version: u32,
    urls: [String; 2],
    fetched_at: Timestamp,
    days: BTreeMap<Date, BidDay>,
}

impl Vatio {
    /// Whether answering for `day` needs the large monthly download.
    pub fn price_setter_needs_download(&self, day: Date) -> bool {
        check_day(day, time::today(self.now())).is_ok() && self.stored_month(day).is_none()
    }

    /// The bids at the margin of each quarter-hour of `day`, or only of the one that
    /// contains the wall-clock time `at` (`HH:MM`).
    pub async fn price_setter(&self, day: Date, at: Option<&str>) -> Result<PriceSetter> {
        let today = time::today(self.now());
        check_day(day, today)?;
        let at = at
            .map(|text| {
                jiff::civil::Time::strptime("%H:%M", text.trim())
                    .map_err(|_| Error::usage(format!("invalid time '{text}': use HH:MM")))
            })
            .transpose()?;

        // The small files first: if they fail, nothing large was fetched for nothing.
        let (prices, prices_source) = self.day_file(Dataset::Prices, day).await?;
        let (links, links_source) = self.day_file(Dataset::Interconnectors, day).await?;
        let prices = omie::read_prices(&prices)?;
        let france = omie::read_france_open(&links)?;
        let (month, cached) = match self.stored_month(day) {
            Some(month) => (month, true),
            None => (self.fetch_month(day, today).await?, false),
        };
        let bids = month.days.get(&day).ok_or_else(|| missing(day, today))?;

        let mut doc = build(day, &prices, &france, bids)?;
        if let Some(at) = at {
            let quarter = format!("{:02}:{:02}", at.hour(), at.minute() / 15 * 15);
            // Twice on the night the clocks go back, never for an hour skipped in spring.
            doc.intervals.retain(|i| i.start.hhmm() == quarter);
            if doc.intervals.is_empty() {
                return Err(Error::usage(format!("{day} has no {quarter} in Madrid")));
            }
            doc.counts = count(&doc.intervals);
        }
        doc.sources = vec![prices_source, links_source];
        let month_files = [Dataset::Bids, Dataset::Units].into_iter().zip(month.urls);
        doc.sources.extend(
            month_files.map(|(dataset, url)| source(dataset, url, month.fetched_at, cached)),
        );
        Ok(doc)
    }

    fn store(&self, name: &str) -> Option<std::path::PathBuf> {
        self.cache.as_ref().map(|cache| cache.dir().join(name))
    }

    /// The month kept from an earlier download, if it can answer for `day`: because it
    /// has the day, or because it is too recent for OMIE to have added it since. Asking
    /// again and again for a day on the edge must not fetch 110 MB each time.
    fn stored_month(&self, day: Date) -> Option<Month> {
        if self.refresh {
            return None;
        }
        let bytes = std::fs::read(self.store(&month_name(day))?).ok()?;
        let month: Month = serde_json::from_slice(&bytes).ok()?;
        let recent = (0..RECHECK_AFTER_SECS)
            .contains(&(self.now().as_second() - month.fetched_at.as_second()));
        (month.version == STORE_VERSION && (month.days.contains_key(&day) || recent))
            .then_some(month)
    }

    async fn fetch_month(&self, day: Date, today: Date) -> Result<Month> {
        let stamp = day.strftime("%Y%m");
        let base = self.omie_url.as_deref();
        let urls = [("curva_pbc_uof", "curva_pbc_uof"), ("cab", "cab")]
            .map(|(folder, stem)| omie::file_url(base, folder, &format!("{stem}_{stamp}.zip")));
        let mut files = Vec::new();
        // Names first: that file is small and appears together with the bids.
        for url in urls.iter().rev() {
            let file = omie::download(url).await?;
            files.push(file.ok_or_else(|| missing(day, today))?);
        }
        let month = Month {
            version: STORE_VERSION,
            days: omie::read_month(&files[1], &files[0])?,
            urls: urls.map(|url| redata::redact(&url)),
            fetched_at: self.now(),
        };
        if let Some(path) = self.store(&month_name(day)) {
            write(&path, &serde_json::to_vec(&month).map_err(Error::internal)?);
        }
        Ok(month)
    }

    /// A small per-day file. These are final by the time the bids are out.
    async fn day_file(&self, dataset: Dataset, day: Date) -> Result<(Vec<u8>, Source)> {
        let folder = match dataset {
            Dataset::Prices => "marginalpdbc",
            _ => "capacidad_inter_pbc",
        };
        let name = format!("{folder}_{}.1", day.strftime("%Y%m%d"));
        let url = omie::file_url(self.omie_url.as_deref(), folder, &name);
        let path = self.store(&format!("omie-{name}"));
        let source = |fetched_at, cached| source(dataset, redata::redact(&url), fetched_at, cached);
        if let Some(path) = path.as_ref().filter(|_| !self.refresh)
            && let Ok(bytes) = std::fs::read(path)
            && let Some(saved) = std::fs::metadata(path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| Timestamp::try_from(t).ok())
        {
            return Ok((bytes, source(saved, true)));
        }
        let bytes = omie::download(&url)
            .await?
            .ok_or_else(|| Error::no_data(format!("OMIE has no {folder} file for {day}")))?;
        // Only an answer that reads as the right file is worth keeping.
        let good = match dataset {
            Dataset::Prices => omie::read_prices(&bytes).is_ok(),
            _ => omie::read_france_open(&bytes).is_ok(),
        };
        if let Some(path) = path.filter(|_| good) {
            write(&path, &bytes);
        }
        Ok((bytes, source(self.now(), false)))
    }
}

fn source(dataset: Dataset, url: String, fetched_at: Timestamp, cached: bool) -> Source {
    Source {
        name: omie::SOURCE_NAME,
        dataset,
        url,
        updated_at: None,
        fetched_at: LocalTime(fetched_at),
        cached,
    }
}

fn month_name(day: Date) -> String {
    format!("omie-margin-{}.json", day.strftime("%Y-%m"))
}

/// Best effort, like the price cache: a read-only directory is not an error.
fn write(path: &std::path::Path, bytes: &[u8]) {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

const LATE_HINT: &str =
    "OMIE publishes bids with unit names about 90 days after the day they are for";

fn missing(day: Date, today: Date) -> Error {
    let late = day
        .checked_add(LATEST_DAYS.days())
        .is_ok_and(|limit| today <= limit);
    if late {
        Error::not_yet(
            format!("the bids for {day} are not published yet"),
            Some(LATE_HINT),
        )
    } else {
        Error::no_data(format!("OMIE has no bids for {day}"))
    }
}

/// Refuse days that cannot be answered before asking OMIE for anything.
fn check_day(day: Date, today: Date) -> Result<()> {
    if day < FIRST_DAY {
        return Err(Error::no_data(format!(
            "price setters are available from {FIRST_DAY} on, when the auction moved to quarter-hours"
        )));
    }
    let earliest = day.checked_add(EARLIEST_DAYS.days());
    if earliest.map_or(true, |earliest| today < earliest) {
        return Err(Error::not_yet(
            format!("the bids for {day} are not published yet"),
            Some(LATE_HINT),
        ));
    }
    Ok(())
}

fn build(
    day: Date,
    prices: &BTreeMap<u16, (i64, i64)>,
    france: &BTreeMap<u16, bool>,
    bids: &BidDay,
) -> Result<PriceSetter> {
    let (start, end) = time::day_bounds(day)?;
    let expected = (end - start).as_secs() / PERIOD_SECS;
    let mut warnings = Vec::new();
    if prices.len() as i64 != expected {
        warnings.push(format!(
            "OMIE's price file has {} of {expected} quarter-hours",
            prices.len()
        ));
    }
    let instant = |n: i64| {
        Timestamp::from_second(start.as_second() + n * PERIOD_SECS)
            .map(LocalTime)
            .map_err(Error::internal)
    };
    let mut off_price = 0;
    let mut intervals = Vec::new();
    for (&period, &(portugal, spain)) in prices {
        let here = bids.bids.iter().filter(|b| b.period == period);
        // A part-accepted bid must be exactly at the price. One that is not means the
        // files disagree, and then it must not be named.
        let (at_price, off): (Vec<&PartBid>, Vec<&PartBid>) = here.partition(|b| b.cents == spain);
        off_price += off.len();
        let named: Vec<MarginBid> = at_price.iter().map(|b| margin_bid(b, bids)).collect();
        intervals.push(SetterInterval {
            start: instant(i64::from(period) - 1)?,
            end: instant(i64::from(period))?,
            eur_per_mwh: spain as f64 / 100.0,
            eur_per_kwh: round(spain as f64 / 100_000.0, 5),
            outcome: match named.len() {
                0 => Outcome::NoBid,
                1 => Outcome::OneBid,
                _ => Outcome::SeveralBids,
            },
            bids: named,
            shared_with_france: *france.get(&period).ok_or_else(|| {
                Error::no_data(format!(
                    "OMIE's interconnector file for {day} is incomplete"
                ))
            })?,
            shared_with_portugal: portugal == spain,
        });
    }
    if off_price > 0 {
        warnings.push(format!(
            "{off_price} part-accepted bids were not at the published price and are left out"
        ));
    }
    Ok(PriceSetter {
        schema: SCHEMA_PRICE_SETTER,
        market: Market::Spot,
        area: AREA_PRICES,
        day: day.to_string(),
        timezone: ZONE,
        counts: count(&intervals),
        intervals,
        warnings,
        sources: Vec::new(),
    })
}

fn margin_bid(bid: &PartBid, day: &BidDay) -> MarginBid {
    let unit = day.units.get(&bid.unit);
    MarginBid {
        unit: bid.unit.clone(),
        name: unit.map(|u| u.name.clone()).filter(|n| !n.is_empty()),
        country: match unit.map(|u| u.country) {
            Some(1) => Country::Spain,
            Some(2) => Country::Portugal,
            _ => Country::Other,
        },
        side: match bid.side {
            omie::Side::Sale => BidSide::Sale,
            omie::Side::Purchase => BidSide::Purchase,
        },
        offered_mw: bid.offered as f64 / 10.0,
        accepted_mw: bid.matched as f64 / 10.0,
        complex: bid.complex,
    }
}

fn count(intervals: &[SetterInterval]) -> OutcomeCounts {
    let mut counts = OutcomeCounts::default();
    for interval in intervals {
        match interval.outcome {
            Outcome::OneBid => counts.one_bid += 1,
            Outcome::SeveralBids => counts.several_bids += 1,
            Outcome::NoBid => counts.no_bid += 1,
        }
    }
    counts
}

/// The answer for people: consecutive quarter-hours with the same answer are one row.
pub fn render(doc: &PriceSetter) -> String {
    const DIM: Style = Style::new().dimmed();
    const BOLD: Style = Style::new().bold();
    let mut out = String::new();
    let Some(first) = doc.intervals.first() else {
        return out;
    };
    let title = first
        .start
        .0
        .to_zoned_datetime(time::madrid())
        .strftime("%a %-d %b %Y")
        .to_string();
    let _ = writeln!(
        out,
        "{BOLD}Who set the price · {title}{BOLD:#} {DIM}· €/MWh, wholesale{DIM:#}\n"
    );

    let mut rows: Vec<(LocalTime, LocalTime, f64, String, bool)> = Vec::new();
    for i in &doc.intervals {
        let answer = answer(i);
        match rows.last_mut() {
            Some(row)
                if row.2 == i.eur_per_mwh && row.3 == answer && row.4 == i.shared_with_france =>
            {
                row.1 = i.end;
            }
            _ => rows.push((i.start, i.end, i.eur_per_mwh, answer, i.shared_with_france)),
        }
    }
    let last = doc.intervals.last().map(|i| i.end);
    // On the night the clocks go back 02:00 to 03:00 happens twice; show offsets so the
    // rows differ.
    let mut starts: Vec<String> = doc.intervals.iter().map(|i| i.start.hhmm()).collect();
    starts.sort();
    let twice = starts.windows(2).any(|w| w[0] == w[1]);
    let offset = |at: LocalTime| match twice {
        true => {
            at.0.to_zoned_datetime(time::madrid())
                .strftime(" %:z")
                .to_string()
        }
        false => String::new(),
    };
    for (start, end, price, answer, france) in &rows {
        let until = if Some(*end) == last && end.hhmm() == "00:00" {
            "24:00".to_owned()
        } else {
            end.hhmm()
        };
        let mark = if *france { "*" } else { " " };
        let _ = writeln!(
            out,
            "  {}{}–{until}{}  {price:>8.2}{mark}  {answer}",
            start.hhmm(),
            offset(*start),
            offset(*end),
        );
    }

    let c = doc.counts;
    if doc.intervals.len() > 1 {
        let _ = writeln!(
            out,
            "\n  {} quarter-hours: one bid set the price in {}, several tied in {}, none here in {}.",
            doc.intervals.len(),
            c.one_bid,
            c.several_bids,
            c.no_bid
        );
    } else {
        out.push('\n');
    }
    let _ = writeln!(
        out,
        "  {DIM}The price is set by the bid that was accepted only in part.\n  Names are OMIE's for the \
         bidding unit, not its owner. Setting a price is how the\n  auction works, not a sign \
         of wrongdoing.{DIM:#}"
    );
    if rows.iter().any(|r| r.4) {
        let _ = writeln!(
            out,
            "  {DIM}* Same price as France, where bids are not public: one there may have set it too.{DIM:#}"
        );
    }
    for warning in &doc.warnings {
        let _ = writeln!(out, "  ! {warning}");
    }
    let _ = writeln!(out, "  {DIM}Source: {}{DIM:#}", omie::SOURCE_NAME);
    out
}

fn answer(interval: &SetterInterval) -> String {
    let label = |b: &MarginBid| match &b.name {
        Some(name) if *name != b.unit => format!("{name} ({})", b.unit),
        _ => b.unit.clone(),
    };
    let who = |b: &MarginBid| {
        let place = match b.country {
            Country::Spain => "",
            Country::Portugal => ", Portugal",
            Country::Other => ", other",
        };
        let side = match b.side {
            BidSide::Sale => "selling",
            BidSide::Purchase => "buying",
        };
        format!("{}{place}, {side}", label(b))
    };
    match interval.bids.as_slice() {
        [] if interval.shared_with_france => {
            "no bid on this side; most likely set in France or beyond".to_owned()
        }
        [] => "no single bid: the price fell between bids".to_owned(),
        [one] => who(one),
        [a, b] => format!("tied: {} and {}", label(a), label(b)),
        many => format!("{} bids tied at this price", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hour_that_happens_twice_shows_its_offset() {
        let show = |day: &str, quarters: u16| {
            let prices = (1..=quarters).map(|n| (n, (n.into(), n.into()))).collect();
            let france = (1..=quarters).map(|n| (n, false)).collect();
            render(&build(day.parse().unwrap(), &prices, &france, &BidDay::default()).unwrap())
        };
        let autumn = show("2025-10-26", 100);
        for row in [
            "02:15 +02:00–02:30 +02:00  ",
            "02:15 +01:00–02:30 +01:00  ",
            "23:45 +01:00–24:00 +01:00  ",
        ] {
            assert_eq!(autumn.matches(row).count(), 1, "{autumn}");
        }
        assert!(show("2025-10-27", 96).contains("  23:45–24:00  "));
    }
}
