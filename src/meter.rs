//! Hourly meter files, as Spanish distributors and Datadis let a household download them.
//!
//! There is no single format, so columns are found by name and the hour labels are read
//! by the convention the file itself shows. What cannot be read for certain is refused:
//! a silent one-hour shift would put use in the wrong window. The supply code (CUPS) is
//! compared, to catch files of two homes, and never kept or printed.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

use jiff::{Timestamp, civil::Date};

use crate::{
    error::{Error, Result},
    time::{day_bounds, madrid},
};

/// Energy taken from the grid in one clock hour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub kwh: f64,
    /// False when the distributor filled the hour in instead of measuring it.
    pub measured: bool,
}

/// A home's readings by Madrid calendar day and clock hour (0 to 23).
#[derive(Debug, Clone, Default)]
pub struct Meter {
    days: BTreeMap<Date, [Option<Reading>; 24]>,
}

/// How a file names its hours.
#[derive(Clone, Copy)]
enum Labels {
    /// 1 to 24: the label is the end of the hour, so 1 is 00:00 to 01:00.
    End,
    /// 0 to 23: the label is the start of the hour.
    Start,
}

struct Row {
    line: usize,
    date: Date,
    label: i8,
    reading: Reading,
}

impl Meter {
    /// Read one or more files of the same home. Files may overlap if they agree.
    pub fn read<P: AsRef<Path>>(paths: &[P]) -> Result<Self> {
        let mut meter = Self::default();
        let mut supply = None;
        for path in paths {
            let path = path.as_ref();
            let name = path.display();
            let bytes = std::fs::read(path)
                .map_err(|err| Error::usage(format!("cannot read the meter file {name}: {err}")))?;
            meter
                .add(&decode(bytes), &mut supply)
                .map_err(|problem| Error::usage(format!("meter file {name}: {problem}")))?;
        }
        Ok(meter)
    }

    /// Readings already in memory, for callers that hold them.
    pub fn from_days(days: impl IntoIterator<Item = (Date, [Option<Reading>; 24])>) -> Self {
        Self {
            days: days.into_iter().collect(),
        }
    }

    pub fn first_day(&self) -> Option<Date> {
        self.days.keys().next().copied()
    }

    pub fn last_day(&self) -> Option<Date> {
        self.days.keys().next_back().copied()
    }

    /// Measured use in one clock hour. `None` when it is missing or was estimated.
    /// The hour that the spring clock change skips counts as zero.
    pub fn measured(&self, date: Date, hour: i8) -> Option<f64> {
        let hours = self.days.get(&date)?;
        match hours[usize::try_from(hour).ok()?] {
            Some(reading) => reading.measured.then_some(reading.kwh),
            None => (hour == 2 && day_hours(date) == 23).then_some(0.0),
        }
    }

    fn add(&mut self, text: &str, supply: &mut Option<String>) -> std::result::Result<(), String> {
        let rows = parse(text, supply)?;
        // Datadis sends a stray 00:00 row now and then beside a full 01:00 to 24:00 day.
        let ends = rows.iter().any(|r| r.label >= 24);
        let labels = if !ends && rows.iter().any(|r| r.label == 0) {
            Labels::Start
        } else {
            Labels::End
        };

        let mut by_day: BTreeMap<Date, Vec<Row>> = BTreeMap::new();
        for row in rows {
            if !(ends && row.label == 0) {
                by_day.entry(row.date).or_default().push(row);
            }
        }
        for (date, rows) in by_day {
            let hours = day_from_rows(date, rows, labels)?;
            let stored = self.days.entry(date).or_default();
            for (hour, reading) in hours.into_iter().enumerate() {
                match (&stored[hour], reading) {
                    (Some(old), Some(new)) if (old.kwh - new.kwh).abs() > 1e-6 => {
                        return Err(format!(
                            "{date} {hour:02}:00 has a different reading in another file"
                        ));
                    }
                    (None, Some(new)) => stored[hour] = Some(new),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// How many hours a Madrid day lasts: 24, or 23 and 25 when the clocks change.
fn day_hours(date: Date) -> i64 {
    day_bounds(date).map_or(24, |(start, end)| {
        (end.as_second() - start.as_second()) / 3600
    })
}

fn day_from_rows(
    date: Date,
    rows: Vec<Row>,
    labels: Labels,
) -> std::result::Result<[Option<Reading>; 24], String> {
    let length = day_hours(date);
    let first = match labels {
        Labels::End => 1,
        Labels::Start => 0,
    };
    let mut seen: BTreeMap<i8, Reading> = BTreeMap::new();
    for row in rows {
        match seen.get(&row.label) {
            // On the 25-hour day some files print the repeated hour under the same label.
            Some(old) if length != 25 && (old.kwh - row.reading.kwh).abs() > 1e-6 => {
                return Err(format!(
                    "line {} repeats an hour of {date} with a different reading",
                    row.line
                ));
            }
            Some(_) => {}
            None => {
                seen.insert(row.label, row.reading);
            }
        }
    }

    // On a clock-change day, labels that run without a gap to the true number of hours,
    // or reach a 25th, count hours elapsed since midnight. Otherwise they are clock times.
    let last = seen.keys().next_back().map_or(0, |label| label - first);
    let unbroken = seen.len() as i64 == length && i64::from(last) == length - 1;
    let elapsed = length != 24 && (unbroken || last == 24);
    let midnight = day_bounds(date).map_err(|e| e.to_string())?.0.as_second();

    let mut hours = [None::<Reading>; 24];
    for (label, reading) in seen {
        let index = label - first;
        let hour = if elapsed {
            Timestamp::from_second(midnight + i64::from(index) * 3600)
                .map_err(|e| e.to_string())?
                .to_zoned_datetime(madrid())
                .hour()
        } else {
            index
        };
        let slot = usize::try_from(hour)
            .ok()
            .and_then(|h| hours.get_mut(h))
            .ok_or_else(|| format!("{date} has an hour labelled {label}"))?;
        *slot = Some(match *slot {
            // The repeated autumn hour: both belong to the same clock hour.
            Some(old) => Reading {
                kwh: old.kwh + reading.kwh,
                measured: old.measured && reading.measured,
            },
            None => reading,
        });
    }
    Ok(hours)
}

/// Text of a file that may be UTF-8, with or without a byte order mark, or Latin-1.
fn decode(bytes: Vec<u8>) -> String {
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|err| err.into_bytes().iter().map(|&b| char::from(b)).collect());
    text.trim_start_matches('\u{feff}').to_owned()
}

/// Split a line on `delimiter`, leaving quoted fields whole.
fn fields(line: &str, delimiter: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c == delimiter && !quoted => out.push(String::new()),
            c => out.last_mut().expect("starts with one field").push(c),
        }
    }
    out.iter().map(|f| f.trim().to_owned()).collect()
}

fn parse(text: &str, supply: &mut Option<String>) -> std::result::Result<Vec<Row>, String> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line.trim()))
        .filter(|(_, line)| !line.is_empty());
    let (_, header) = lines.next().ok_or("it is empty")?;
    let delimiter = [';', '\t', ',']
        .into_iter()
        .max_by_key(|&d| (header.matches(d).count(), d == ';'))
        .expect("the list is not empty");
    let names: HashMap<String, usize> = fields(&header.to_lowercase(), delimiter)
        .into_iter()
        .enumerate()
        .map(|(i, name)| (name.replace('é', "e"), i))
        .collect();
    let column = |wanted: &[&str]| wanted.iter().find_map(|name| names.get(*name).copied());

    let missing = |what: &str| {
        format!(
            "no {what} column found in the first line. Expected an hourly file with columns such \
             as Fecha, Hora and Consumo_kWh"
        )
    };
    let date_at = column(&["fecha", "data", "date"]).ok_or_else(|| missing("date"))?;
    let hour_at = column(&["hora", "time", "hour"]).ok_or_else(|| missing("hour"))?;
    // Only names that state kWh: a bare "consumo" may be in Wh.
    let kwh_at = column(&["consumo_kwh", "ae_kwh", "consumptionkwh", "consumption_kwh"])
        .ok_or_else(|| missing("consumption in kWh"))?;
    let supply_at = column(&["cups"]);
    let method_at = column(&[
        "metodo_obtencion",
        "metodoobtencion",
        "obtainmethod",
        "real/estimado",
        "lectura real/estimada",
    ]);

    let mut rows = Vec::new();
    for (line, text) in lines {
        let values = fields(text, delimiter);
        let get = |at: usize| values.get(at).map_or("", String::as_str);
        // A closing line of separators, or an hour with no reading yet.
        if get(date_at).is_empty() || get(kwh_at).is_empty() {
            continue;
        }
        if let Some(code) = supply_at.map(get).filter(|code| !code.is_empty()) {
            match supply {
                Some(known) if known != code => {
                    return Err("it holds more than one supply point (CUPS); \
                                a test needs the readings of one home"
                        .into());
                }
                Some(_) => {}
                None => *supply = Some(code.to_owned()),
            }
        }
        // Messages name the line and not its contents, which are personal data.
        let bad = |what: &str| format!("line {line} has {what}");
        rows.push(Row {
            line,
            date: parse_date(get(date_at)).ok_or_else(|| bad("a date that cannot be read"))?,
            label: parse_label(get(hour_at)).ok_or_else(|| {
                bad("an hour that cannot be read: whole hours are needed, such as 1 or 01:00")
            })?,
            reading: Reading {
                kwh: parse_kwh(get(kwh_at))
                    .ok_or_else(|| bad("a consumption that cannot be read"))?,
                measured: !method_at.is_some_and(|at| get(at).to_lowercase().starts_with('e')),
            },
        });
    }
    if rows.is_empty() {
        return Err("it has no readings".into());
    }
    Ok(rows)
}

/// `26/11/2026`, `2026/11/26`, `2026-11-26` or `26-11-2026`.
fn parse_date(text: &str) -> Option<Date> {
    let parts: Vec<&str> = text.split(['/', '-']).collect();
    let [a, b, c] = parts[..] else { return None };
    let (y, m, d) = if a.len() == 4 { (a, b, c) } else { (c, b, a) };
    if y.len() != 4 {
        return None;
    }
    Date::new(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?).ok()
}

/// `7`, `07`, `07:00` or `07:00:00`. Quarter-hours are not hours.
fn parse_label(text: &str) -> Option<i8> {
    let mut parts = text.split(':');
    let hour = parts.next()?.parse().ok()?;
    (parts.all(|p| p == "00") && (0..=25).contains(&hour)).then_some(hour)
}

/// `0,123`, `0.123` or `1.234,5`.
fn parse_kwh(text: &str) -> Option<f64> {
    let plain = if text.contains(',') {
        text.replace('.', "").replace(',', ".")
    } else {
        text.to_owned()
    };
    plain
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> std::result::Result<Meter, String> {
        let mut meter = Meter::default();
        meter.add(text, &mut None).map(|()| meter)
    }

    fn day(text: &str) -> Date {
        text.parse().unwrap()
    }

    /// A file for one day, with the given labels and the value 1, 2, 3...
    fn file(date: &str, labels: impl IntoIterator<Item = String>) -> String {
        let mut out = String::from("CUPS;Fecha;Hora;Consumo_kWh;Metodo_obtencion\n");
        for (i, label) in labels.into_iter().enumerate() {
            out += &format!("ES00XX;{date};{label};{},5;Real\n", i + 1);
        }
        out
    }

    #[test]
    fn hours_numbered_from_one_name_the_end_of_the_hour() {
        let numbers = read(&file("26/11/2026", (1..=24).map(|h| h.to_string()))).unwrap();
        let clock = read(&file("2026/11/26", (1..=24).map(|h| format!("{h:02}:00")))).unwrap();
        for meter in [numbers, clock] {
            assert_eq!(meter.measured(day("2026-11-26"), 0), Some(1.5));
            assert_eq!(meter.measured(day("2026-11-26"), 23), Some(24.5));
        }
    }

    #[test]
    fn hours_numbered_from_zero_name_the_start_of_the_hour() {
        let meter = read(&file("2026-11-26", (0..24).map(|h| format!("{h:02}:00")))).unwrap();
        assert_eq!(meter.measured(day("2026-11-26"), 0), Some(1.5));
        assert_eq!(meter.measured(day("2026-11-26"), 23), Some(24.5));
    }

    #[test]
    fn a_stray_midnight_row_beside_a_full_day_is_dropped() {
        let mut text = file("2026/11/26", (1..=24).map(|h| format!("{h:02}:00")));
        text += "ES00XX;2026/11/26;00:00;99,0;Real\n";
        let meter = read(&text).unwrap();
        assert_eq!(meter.measured(day("2026-11-26"), 0), Some(1.5));
        assert_eq!(meter.measured(day("2026-11-26"), 23), Some(24.5));
    }

    #[test]
    fn clock_change_days_put_every_reading_in_its_clock_hour() {
        // 25 hours: 02:00 happens twice (third and fourth readings).
        let autumn = read(&file("25/10/2026", (1..=25).map(|h| h.to_string()))).unwrap();
        let date = day("2026-10-25");
        assert_eq!(autumn.measured(date, 1), Some(2.5));
        assert_eq!(autumn.measured(date, 2), Some(3.5 + 4.5));
        assert_eq!(autumn.measured(date, 3), Some(5.5));
        assert_eq!(autumn.measured(date, 23), Some(25.5));

        // 23 hours: 02:00 does not happen.
        let spring = read(&file("29/03/2026", (1..=23).map(|h| h.to_string()))).unwrap();
        let date = day("2026-03-29");
        assert_eq!(spring.measured(date, 1), Some(2.5));
        assert_eq!(spring.measured(date, 2), Some(0.0));
        assert_eq!(spring.measured(date, 3), Some(3.5));
        assert_eq!(spring.measured(date, 23), Some(23.5));

        // The same day labelled by clock time, skipping the missing hour.
        let labels = (1..=24).filter(|h| *h != 3).map(|h| h.to_string());
        let clock = read(&file("29/03/2026", labels)).unwrap();
        assert_eq!(clock.measured(date, 3), Some(3.5));
        assert_eq!(clock.measured(date, 23), Some(23.5));
    }

    #[test]
    fn other_headers_encodings_and_number_styles_are_read() {
        let catalan = "\u{feff}CUPS;Data;Hora;AE_kWh;LECTURA REAL/ESTIMADA\nX;26/11/2026;1;0,25;E\nX;26/11/2026;2;1.234,5;R\n";
        let meter = read(&decode(catalan.as_bytes().to_vec())).unwrap();
        assert_eq!(meter.measured(day("2026-11-26"), 0), None, "estimated");
        assert_eq!(meter.measured(day("2026-11-26"), 1), Some(1234.5));

        // Import, not export, and a Latin-1 accent in a column that is not UTF-8.
        let latin1 = b"CUPS,Fecha,Hora,AS_kWh,AE_kWh,M\xe9todo_obtencion\nX,2026-11-26,1,9.0,\"0,5\",Estimada\nX,2026-11-26,2,9.0,0.75,Real\n";
        let meter = read(&decode(latin1.to_vec())).unwrap();
        assert_eq!(meter.measured(day("2026-11-26"), 0), None, "estimated");
        assert_eq!(meter.measured(day("2026-11-26"), 1), Some(0.75));
    }

    #[test]
    fn unreadable_files_are_refused_without_printing_personal_data() {
        let header = "CUPS;Fecha;Hora;Consumo_kWh\n";
        for (text, expected) in [
            (String::new(), "empty"),
            (
                "CUPS;Fecha;Hora;Consumo\nES1;26/11/2026;1;500".into(),
                "in kWh",
            ),
            (format!("{header}ES1;26/11/2026;01:15;0,1"), "whole hours"),
            (format!("{header}ES1;31/02/2026;1;0,1"), "line 2 has a date"),
            (
                format!("{header}ES1;26/11/2026;1;abc"),
                "line 2 has a consumption",
            ),
            (
                format!("{header}ES1;26/11/2026;1;0,1\nES2;26/11/2026;2;0,1"),
                "more than one supply",
            ),
            (
                format!("{header}ES1;26/11/2026;1;0,1\nES1;26/11/2026;1;0,2"),
                "line 3 repeats",
            ),
            (header.into(), "no readings"),
        ] {
            let problem = read(&text).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
            assert!(
                !problem.contains("ES1") && !problem.contains("ES2"),
                "{problem}"
            );
        }
    }
}
