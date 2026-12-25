//! A fair test for one home: does running something at other hours really move use?
//!
//! Days are taken in pairs and a coin picks which day of each pair follows the new
//! habit. The two days of a pair share weather, season and visitors, so what is left
//! between them, over enough pairs, is the habit. The judgement uses the same coin: it
//! asks how often other coin results would have shown as much (a sign-flip test), which
//! holds however irregular the home is.
//!
//! Everything that decides the verdict is fixed in the plan, before the first day. The
//! coin flips are derived from those choices, so a plan edited afterwards no longer
//! matches its own days and is refused.

use jiff::{Timestamp, ToSpan, civil::Date};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    meter::Meter,
    model::round,
    time::{self, LocalTime, madrid},
};

pub const SCHEMA_PLAN: &str = "vatio.trial_plan/v1";
pub const SCHEMA_VERDICT: &str = "vatio.trial_verdict/v1";

/// Lengths a test can have. Whole fortnights keep every weekday equally represented.
const LENGTHS: [usize; 4] = [14, 28, 42, 56];
/// The chance of a definite answer a test needs before it is worth anyone's effort.
const ENOUGH: f64 = 0.80;
/// Tests replayed on the home's own past to work out that chance.
const REPLAYS: usize = 400;
/// The past used for it: the last year at most.
const HISTORY_DAYS: usize = 365;
/// Chance of error allowed on each side of the 95% interval.
const TAIL: f64 = 0.025;
/// With fewer pairs than this no result could be told from chance.
const MIN_PAIRS: usize = 6;
/// Up to this many pairs every other coin result is tried; above it, a sample is.
const EXACT_PAIRS: usize = 14;
const SAMPLED: usize = 9_999;

// ---------------------------------------------------------------------------------
// Hours
// ---------------------------------------------------------------------------------

/// A run of whole clock hours, which may cross midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hours {
    start: i8,
    len: i8,
}

impl Hours {
    /// Parse `20:00-23:00` or `20-23`. The end may be `24:00` or past midnight.
    pub fn parse(text: &str) -> Result<Self> {
        let hour = |part: &str| -> Option<i8> {
            let part = part.trim();
            let hour = part.strip_suffix(":00").unwrap_or(part);
            hour.parse().ok().filter(|h| (0..=24).contains(h))
        };
        text.split_once(['-', '–'])
            .and_then(|(a, b)| Some((hour(a)?, hour(b)?)))
            .map(|(a, b)| Self {
                start: a % 24,
                len: (b - a).rem_euclid(24),
            })
            .filter(|hours| hours.len > 0)
            .ok_or_else(|| {
                Error::usage(format!(
                    "invalid hours '{text}': use whole hours such as 20:00-23:00"
                ))
            })
    }

    fn end(self) -> i8 {
        (self.start + self.len) % 24
    }

    fn clock_hours(self) -> impl Iterator<Item = i8> {
        (0..self.len).map(move |i| (self.start + i) % 24)
    }
}

impl std::fmt::Display for Hours {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let end = if self.end() == 0 { 24 } else { self.end() };
        write!(f, "{:02}:00-{end:02}:00", self.start)
    }
}

/// The two sets of hours, and the hour at which one test day gives way to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Move {
    usual: Hours,
    instead: Hours,
    cut: i8,
}

impl Move {
    /// A test day must hold both runs of hours whole. It begins in the middle of the
    /// longer stretch between them, so "20:00, or 03:00 instead" is one night, and
    /// "20:00, or 13:00 instead" is one calendar day.
    fn new(usual: Hours, instead: Hours) -> Result<Self> {
        if usual
            .clock_hours()
            .any(|h| instead.clock_hours().any(|i| i == h))
        {
            return Err(Error::usage(format!(
                "the usual hours {usual} and the new hours {instead} overlap"
            )));
        }
        let after_usual = (instead.start - usual.end()).rem_euclid(24);
        let after_instead = (usual.start - instead.end()).rem_euclid(24);
        let cut = if after_usual > after_instead {
            usual.end() + after_usual / 2
        } else {
            instead.end() + after_instead / 2
        };
        Ok(Self {
            usual,
            instead,
            cut: cut % 24,
        })
    }

    fn date_of(&self, day: Date, hour: i8) -> Result<Date> {
        if hour >= self.cut {
            Ok(day)
        } else {
            day.tomorrow().map_err(|_| out_of_range(day))
        }
    }

    /// When `hours` begins and ends within the test day that starts on `day`.
    fn span(&self, day: Date, hours: Hours) -> Result<(LocalTime, LocalTime)> {
        let date = self.date_of(day, hours.start)?;
        let end = if hours.start + hours.len >= 24 {
            date.tomorrow().map_err(|_| out_of_range(day))?
        } else {
            date
        };
        Ok((instant(date, hours.start)?, instant(end, hours.end())?))
    }

    /// Measured use in `(usual, instead)` hours of a test day; `None` if any is missing.
    fn uses(&self, meter: &Meter, day: Date) -> Option<(f64, f64)> {
        let sum = |hours: Hours| {
            hours
                .clock_hours()
                .map(|h| meter.measured(self.date_of(day, h).ok()?, h))
                .sum::<Option<f64>>()
        };
        Some((sum(self.usual)?, sum(self.instead)?))
    }
}

fn out_of_range(day: Date) -> Error {
    Error::usage(format!("the date {day} is out of range"))
}

fn instant(date: Date, hour: i8) -> Result<LocalTime> {
    date.at(hour, 0, 0, 0)
        .to_zoned_datetime(madrid())
        .map(|z| LocalTime(z.timestamp()))
        .map_err(|_| out_of_range(date))
}

fn add_days(day: Date, days: usize) -> Result<Date> {
    i32::try_from(days)
        .ok()
        .and_then(|n| day.checked_add(n.days()).ok())
        .ok_or_else(|| out_of_range(day))
}

// ---------------------------------------------------------------------------------
// Chance
// ---------------------------------------------------------------------------------

/// SplitMix64: small, and the same on every machine, so a plan can be checked anywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn coin(&mut self) -> bool {
        self.next() >> 63 == 1
    }
}

/// The sign-flip test for a number of pairs: which pairs each alternative coin result
/// would have swapped.
struct SignFlip {
    swaps: Vec<u32>,
    /// How many alternatives may lie beyond each end of the interval.
    rank: usize,
}

impl SignFlip {
    fn new(pairs: usize) -> Self {
        let swaps: Vec<u32> = if pairs <= EXACT_PAIRS {
            (1..1u32 << pairs).collect()
        } else {
            let mut rng = Rng(pairs as u64);
            let mask = (1u64 << pairs) - 1;
            std::iter::repeat_with(|| (rng.next() & mask) as u32)
                .filter(|&swap| swap != 0)
                .take(SAMPLED)
                .collect()
        };
        let rank = (TAIL * (swaps.len() + 1) as f64).floor() as usize;
        Self { swaps, rank }
    }

    /// The 95% interval for the effect behind the pair differences: every value whose
    /// removal would leave differences the coin could have produced. Its ends are the
    /// means over the swapped pairs, counted in from both sides (Hartigan's typical
    /// values).
    fn interval(&self, differences: &[f64]) -> (f64, f64) {
        // Sums over any set of pairs, from two tables of half the pairs each.
        let (left, right) = differences.split_at(differences.len() / 2);
        let table = |part: &[f64]| {
            let mut sums = vec![0.0; 1 << part.len()];
            for set in 1..sums.len() {
                let lowest = set.trailing_zeros() as usize;
                sums[set] = sums[set & (set - 1)] + part[lowest];
            }
            sums
        };
        let (low, high) = (table(left), table(right));
        let mut means: Vec<f64> = self
            .swaps
            .iter()
            .map(|&swap| {
                let swap = swap as usize;
                let sum = low[swap & (low.len() - 1)] + high[swap >> left.len()];
                sum / f64::from(swap.count_ones())
            })
            .collect();
        let last = means.len() - self.rank;
        let lower = *means
            .select_nth_unstable_by(self.rank - 1, f64::total_cmp)
            .1;
        let upper = *means.select_nth_unstable_by(last, f64::total_cmp).1;
        (lower, upper)
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

// ---------------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------------

/// What a test day asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Habit {
    /// Run it in the new hours.
    New,
    /// Run it in the usual hours, as before the test.
    Usual,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PlanDay {
    /// The date this test day starts on.
    #[schemars(with = "String")]
    pub day: Date,
    pub habit: Habit,
    /// When to run it on this test day. In the new hours this may be the next morning.
    pub run_from: LocalTime,
    pub run_until: LocalTime,
}

/// A coin-flip test of one habit, fixed before it starts.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TrialPlan {
    /// Always `vatio.trial_plan/v1`.
    #[schemars(extend("const" = SCHEMA_PLAN))]
    pub schema: &'static str,
    pub timezone: &'static str,
    pub created_at: LocalTime,
    /// The hours the use normally falls in, such as `20:00-23:00`.
    pub usual_hours: String,
    /// The hours being tried instead.
    pub new_hours: String,
    /// The smallest shift that counts as success, averaged over the days of the new habit.
    pub at_least_kwh_per_day: f64,
    #[schemars(with = "String")]
    pub first_day: Date,
    /// Number of test days. Half follow the new habit.
    #[schemars(schema_with = "count")]
    pub length_days: usize,
    /// Clock time at which one test day ends and the next begins.
    pub day_starts_at: String,
    /// When the last test day ends. There is no verdict before this.
    pub ends_at: LocalTime,
    /// The chance, in percent, that the test gives a definite answer: "worked" if the
    /// habit moves `at_least_kwh_per_day`, "did not work" if it moves nothing. The lower
    /// of the two. From replaying the test on this home's past, with every day followed.
    pub chance_of_answer_percent: f64,
    pub history: History,
    /// The coin's seed. The days are derived from it and from the choices above.
    pub seed: String,
    pub days: Vec<PlanDay>,
}

/// The past readings a plan was worked out from.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct History {
    #[schemars(with = "String")]
    pub from: Date,
    #[schemars(with = "String")]
    pub to: Date,
    /// Days in that range with every needed hour measured.
    #[schemars(schema_with = "count")]
    pub complete_days: usize,
    /// Average use in the usual hours: the most that could be moved.
    pub usual_hours_kwh_per_day: f64,
}

/// A plain non-negative integer, without the Rust-specific `format` schemars adds.
fn count(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": "integer", "minimum": 0})
}

/// What to test.
#[derive(Debug, Clone)]
pub struct TrialQuery {
    pub usual: Hours,
    pub instead: Hours,
    pub at_least_kwh: f64,
    /// Date of the first test day; the next one that has not begun when `None`.
    pub start: Option<Date>,
}

/// The choices that decide a verdict. The coin flips follow from them.
struct Terms {
    habit: Move,
    /// Hundredths of a kWh, so that the value survives a round trip through JSON.
    at_least_centi: i64,
    first_day: Date,
    length: usize,
    seed: u64,
}

impl Terms {
    fn at_least(&self) -> f64 {
        self.at_least_centi as f64 / 100.0
    }

    fn days(&self) -> Result<Vec<PlanDay>> {
        let text = format!(
            "{}|{}|{}|{}|{}|{}",
            self.seed,
            self.habit.usual,
            self.habit.instead,
            self.at_least_centi,
            self.first_day,
            self.length
        );
        // FNV-1a over every choice: change one and the coins fall differently.
        let mixed = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        let mut rng = Rng(mixed);
        let mut days = Vec::with_capacity(self.length);
        for pair in 0..self.length / 2 {
            let first_is_new = rng.coin();
            for (offset, new) in [(0, first_is_new), (1, !first_is_new)] {
                let day = add_days(self.first_day, 2 * pair + offset)?;
                let (habit, hours) = if new {
                    (Habit::New, self.habit.instead)
                } else {
                    (Habit::Usual, self.habit.usual)
                };
                let (run_from, run_until) = self.habit.span(day, hours)?;
                days.push(PlanDay {
                    day,
                    habit,
                    run_from,
                    run_until,
                });
            }
        }
        Ok(days)
    }

    fn ends_at(&self) -> Result<LocalTime> {
        instant(add_days(self.first_day, self.length)?, self.habit.cut)
    }
}

/// The home's past: use in the usual and in the new hours, one entry per complete day.
type Past = [(f64, f64)];

/// Replays the test on stretches of the past, each with its own coin flips. Returns the
/// share that would say "worked" with an appliance of `size` kWh following the coin,
/// and the share that would say "did not work" with nothing moved.
fn replay(past: &Past, length: usize, size: f64, at_least: f64) -> (f64, f64) {
    let flip = SignFlip::new(length / 2);
    let mut rng = Rng(length as u64);
    let (mut worked, mut did_not) = (0, 0);
    for _ in 0..REPLAYS {
        let start = rng.below(past.len() - length + 1);
        let (idle, moved): (Vec<f64>, Vec<f64>) = past[start..start + length]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let (new, usual) = if rng.coin() {
                    (pair[0], pair[1])
                } else {
                    (pair[1], pair[0])
                };
                let idle = moved_between(new, usual);
                // An appliance can only move what was there that day.
                (idle, idle + new.0.min(size))
            })
            .unzip();
        worked += usize::from(flip.interval(&moved).0 > 0.0);
        did_not += usize::from(flip.interval(&idle).1 < at_least);
    }
    let share = |hits: usize| hits as f64 / REPLAYS as f64;
    (share(worked), share(did_not))
}

/// How much more of the use fell in the new hours on one day than on the other. Moving
/// 1 kWh lowers one side by 1 and raises the other by 1, hence the half.
fn moved_between(new: (f64, f64), usual: (f64, f64)) -> f64 {
    ((new.1 - new.0) - (usual.1 - usual.0)) / 2.0
}

/// The chance of a definite answer from a test of `length` days, if the habit moves
/// `at_least` kWh a day on average, or nothing.
fn chance(past: &Past, length: usize, at_least: f64) -> f64 {
    let average =
        |size: f64| past.iter().map(|day| day.0.min(size)).sum::<f64>() / past.len() as f64;
    // The appliance size that moves `at_least` on the average day.
    let (mut low, mut high) = (0.0, past.iter().map(|day| day.0).fold(0.0, f64::max));
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        if average(middle) < at_least {
            low = middle;
        } else {
            high = middle;
        }
    }
    let (worked, did_not) = replay(past, length, high, at_least);
    worked.min(did_not)
}

/// Plan a test, or refuse one that could not reach an answer in this home.
pub fn plan(meter: &Meter, query: &TrialQuery, now: Timestamp) -> Result<TrialPlan> {
    let seed = getrandom::u64().map_err(Error::internal)?;
    plan_with_seed(meter, query, now, seed)
}

fn plan_with_seed(
    meter: &Meter,
    query: &TrialQuery,
    now: Timestamp,
    seed: u64,
) -> Result<TrialPlan> {
    let habit = Move::new(query.usual, query.instead)?;
    let at_least_centi = (query.at_least_kwh * 100.0).round();
    if !(1.0..=100_000.0).contains(&at_least_centi) {
        return Err(Error::usage(
            "the smallest shift that counts must be between 0.01 and 1000 kWh a day",
        ));
    }
    let at_least = at_least_centi / 100.0;

    let begun = |day: Date| instant(day, habit.cut).map(|at| at.0 <= now);
    let today = time::today(now);
    let first_day = match query.start {
        Some(day) if begun(day)? => {
            return Err(Error::usage(format!(
                "the test cannot start on {day}: that test day has already begun, and the coin \
                 must be flipped first"
            )));
        }
        Some(day) => day,
        None if begun(today)? => add_days(today, 1)?,
        None => today,
    };

    let (Some(file_from), Some(to)) = (meter.first_day(), meter.last_day()) else {
        return Err(Error::usage("the meter file has no readings"));
    };
    let year_ago = to
        .checked_sub(((HISTORY_DAYS - 1) as i64).days())
        .map_err(|_| out_of_range(to))?;
    let from = file_from.max(year_ago);
    let past: Vec<(f64, f64)> = from
        .series(1.day())
        .take_while(|day| *day <= to)
        .filter_map(|day| habit.uses(meter, day))
        .collect();
    if past.len() < 2 * LENGTHS[0] {
        return Err(Error::usage(format!(
            "the meter file has {} complete days; at least {} are needed to tell how long a test \
             must be in this home",
            past.len(),
            2 * LENGTHS[0]
        )));
    }

    let there = mean(&past.iter().map(|day| day.0).collect::<Vec<_>>());
    if there < at_least {
        return Err(Error::usage(format!(
            "this home uses {there:.2} kWh a day on average between {}, so {at_least} kWh a day \
             cannot be moved out of those hours",
            query.usual
        )));
    }

    let possible: Vec<usize> = LENGTHS.into_iter().filter(|n| *n <= past.len()).collect();
    let chosen = possible
        .iter()
        .map(|&length| (length, chance(&past, length, at_least)))
        .find(|(_, chance)| *chance >= ENOUGH);
    let Some((length, chance)) = chosen else {
        return Err(refusal(
            &past,
            *possible.last().expect("28 days fit"),
            at_least,
            there,
        ));
    };

    let terms = Terms {
        habit,
        at_least_centi: at_least_centi as i64,
        first_day,
        length,
        seed,
    };
    Ok(TrialPlan {
        schema: SCHEMA_PLAN,
        timezone: time::ZONE,
        created_at: LocalTime(now),
        usual_hours: query.usual.to_string(),
        new_hours: query.instead.to_string(),
        at_least_kwh_per_day: at_least,
        first_day,
        length_days: length,
        day_starts_at: format!("{:02}:00", habit.cut),
        ends_at: terms.ends_at()?,
        chance_of_answer_percent: (chance * 100.0).round(),
        history: History {
            from,
            to,
            complete_days: past.len(),
            usual_hours_kwh_per_day: round(there, 2),
        },
        seed: format!("{seed:016x}"),
        days: terms.days()?,
    })
}

/// Why no test is offered, and what would change that.
fn refusal(past: &Past, longest: usize, at_least: f64, there: f64) -> Error {
    let reached = chance(past, longest, at_least);
    // In tenths of a kWh: the smallest shift that the longest test would settle.
    let (mut fails, mut works) = (
        (at_least * 10.0).floor() as i64,
        (there * 10.0).floor() as i64,
    );
    let settles = |tenths: i64| chance(past, longest, tenths as f64 / 10.0) >= ENOUGH;
    let advice = if works > fails && settles(works) {
        while works - fails > 1 {
            let middle = i64::midpoint(works, fails);
            if settles(middle) {
                works = middle;
            } else {
                fails = middle;
            }
        }
        format!(
            "The smallest shift it could settle here is about {:.1} kWh a day",
            works as f64 / 10.0
        )
    } else {
        "Not even moving everything used in those hours would stand out here".to_owned()
    };
    let history = if longest < LENGTHS[LENGTHS.len() - 1] {
        "; a meter file with more past days would allow a longer test"
    } else {
        ""
    };
    Error::usage(format!(
        "this home's use varies too much to test a shift of {at_least} kWh a day: after {longest} \
         days the chance of a definite answer would be {:.0}%, and {:.0}% is needed. {advice}{history}",
        reached * 100.0,
        ENOUGH * 100.0
    ))
}

impl TrialPlan {
    /// Write the plan to a new file. Never replaces one: flipping the coins again after
    /// seeing how they fell would undo the test.
    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        use std::io::Write;
        let mut text = serde_json::to_string_pretty(self).map_err(Error::internal)?;
        text.push('\n');
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|err| {
                let name = path.display();
                Error::usage(if err.kind() == std::io::ErrorKind::AlreadyExists {
                    format!(
                        "{name} already exists and may hold a test that is running; choose another \
                         name for the new plan"
                    )
                } else {
                    format!("cannot write the plan to {name}: {err}")
                })
            })
    }
}

// ---------------------------------------------------------------------------------
// The verdict
// ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Use moved to the new hours, by more than chance explains.
    Worked,
    /// The habit did not move the amount the plan set as success.
    DidNotWork,
    /// The readings fit both. This is not evidence that the habit does nothing.
    CannotTell,
}

/// An estimate with its 95% interval, in kWh a day.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct Estimate {
    pub kwh_per_day: f64,
    pub low: f64,
    pub high: f64,
}

/// What the meter says about a finished test.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TrialVerdict {
    /// Always `vatio.trial_verdict/v1`.
    #[schemars(extend("const" = SCHEMA_VERDICT))]
    pub schema: &'static str,
    pub verdict: Verdict,
    /// The verdict in words. Quote this rather than rewording it.
    pub summary: String,
    pub usual_hours: String,
    pub new_hours: String,
    #[schemars(with = "String")]
    pub first_day: Date,
    #[schemars(schema_with = "count")]
    pub length_days: usize,
    /// The smallest shift that counts as success, as fixed in the plan.
    pub at_least_kwh_per_day: f64,
    /// Use moved from the usual to the new hours on days of the new habit. Decides the
    /// verdict.
    pub moved: Estimate,
    /// Change in the usual hours on days of the new habit. Negative is less use.
    pub change_in_usual_hours: Estimate,
    /// Change in the new hours on days of the new habit.
    pub change_in_new_hours: Estimate,
    /// Change in both together. Near zero when use only moved.
    pub net_change: Estimate,
    /// Pairs of days with every needed hour measured, which are the ones compared.
    #[schemars(schema_with = "count")]
    pub pairs_compared: usize,
    #[schemars(schema_with = "count")]
    pub pairs_planned: usize,
}

/// The parts of a saved plan that a verdict depends on.
#[derive(Deserialize)]
struct SavedPlan {
    schema: String,
    usual_hours: String,
    new_hours: String,
    at_least_kwh_per_day: f64,
    first_day: Date,
    length_days: usize,
    seed: String,
    days: Vec<SavedDay>,
}

#[derive(Deserialize)]
struct SavedDay {
    day: Date,
    habit: Habit,
}

/// The text of a saved plan.
pub fn read_plan(path: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(path)
        .map_err(|err| Error::usage(format!("cannot read the plan {}: {err}", path.display())))
}

/// Judge a finished test. `plan` is the text of the saved plan.
pub fn verdict(plan: &str, meter: &Meter, now: Timestamp) -> Result<TrialVerdict> {
    let plan: SavedPlan = serde_json::from_str(plan)
        .map_err(|err| Error::usage(format!("this is not a saved test plan: {err}")))?;
    if plan.schema != SCHEMA_PLAN {
        return Err(Error::usage(format!(
            "this is not a test plan this version can read: expected schema {SCHEMA_PLAN}"
        )));
    }
    let changed = || {
        Error::usage(
            "this plan was changed after the coins were flipped, so it cannot give a fair verdict",
        )
    };
    if !LENGTHS.contains(&plan.length_days) {
        return Err(changed());
    }
    let terms = Terms {
        habit: Move::new(
            Hours::parse(&plan.usual_hours)?,
            Hours::parse(&plan.new_hours)?,
        )?,
        at_least_centi: (plan.at_least_kwh_per_day * 100.0).round() as i64,
        first_day: plan.first_day,
        length: plan.length_days,
        seed: u64::from_str_radix(&plan.seed, 16).map_err(|_| changed())?,
    };
    let days = terms.days()?;
    let same = days.len() == plan.days.len()
        && (days.iter().zip(&plan.days)).all(|(a, b)| a.day == b.day && a.habit == b.habit);
    if !same {
        return Err(changed());
    }

    // Looking early and stopping on a good day is how chance gets mistaken for success.
    let ends_at = terms.ends_at()?;
    if now < ends_at.0 {
        return Err(Error::not_yet(
            format!(
                "the test runs until {} {}; there is no verdict before it ends",
                ends_at.date(),
                ends_at.hhmm()
            ),
            Some("judging early would make chance look like success; keep following the plan"),
        ));
    }
    let last_day = days.last().expect("a plan has days").day;
    let needed = [terms.habit.usual, terms.habit.instead]
        .into_iter()
        .flat_map(Hours::clock_hours)
        .map(|hour| terms.habit.date_of(last_day, hour))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .expect("windows are never empty");
    if meter.last_day().is_none_or(|last| last < needed) {
        return Err(Error::not_yet(
            format!("the meter file does not reach {needed}, the end of the test"),
            Some("distributors publish readings some days late; download the file again later"),
        ));
    }

    let pairs: Vec<[(f64, f64); 2]> = days
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|pair| {
            let first = terms.habit.uses(meter, pair[0].day)?;
            let second = terms.habit.uses(meter, pair[1].day)?;
            Some(match pair[0].habit {
                Habit::New => [first, second],
                Habit::Usual => [second, first],
            })
        })
        .collect();
    if pairs.len() < MIN_PAIRS {
        return Err(Error::no_data(format!(
            "only {} of {} pairs of days have every needed hour measured, too few to judge",
            pairs.len(),
            days.len() / 2
        )));
    }
    Ok(judge(&terms, &pairs, days.len() / 2))
}

/// `pairs` hold the day of the new habit first.
fn judge(terms: &Terms, pairs: &[[(f64, f64); 2]], pairs_planned: usize) -> TrialVerdict {
    let flip = SignFlip::new(pairs.len());
    let estimate = |difference: &dyn Fn((f64, f64), (f64, f64)) -> f64| {
        let differences: Vec<f64> = pairs
            .iter()
            .map(|[new, usual]| difference(*new, *usual))
            .collect();
        let (low, high) = flip.interval(&differences);
        Estimate {
            kwh_per_day: mean(&differences),
            low,
            high,
        }
    };
    let moved = estimate(&moved_between);
    let usual_change = estimate(&|new, usual| new.0 - usual.0);
    let new_change = estimate(&|new, usual| new.1 - usual.1);
    let net = estimate(&|new, usual| (new.0 + new.1) - (usual.0 + usual.1));

    let at_least = terms.at_least();
    // More use in the new hours with none leaving the usual ones is not a shift.
    let only_added = net.low > 0.0 && usual_change.high >= 0.0;
    let verdict = if moved.high < at_least {
        Verdict::DidNotWork
    } else if moved.low > 0.0 && !only_added {
        Verdict::Worked
    } else {
        Verdict::CannotTell
    };

    let (usual, new) = (terms.habit.usual, terms.habit.instead);
    let range = format!("95% interval {:.2} to {:.2}", moved.low, moved.high);
    let shift = format!("{:.2} kWh a day", moved.kwh_per_day);
    let mut summary = match verdict {
        Verdict::Worked => {
            format!(
                "It worked: {shift} moved from {usual} to {new} on days of the new habit ({range})."
            )
        }
        Verdict::DidNotWork if moved.low > 0.0 => format!(
            "It did not work: some use moved, {shift} ({range}), but less than the {at_least} kWh \
             a day the plan set as success."
        ),
        Verdict::DidNotWork => format!(
            "It did not work: the new habit did not move {at_least} kWh a day from {usual} to \
             {new}. The estimate is {shift} ({range})."
        ),
        Verdict::CannotTell if moved.low > 0.0 => format!(
            "The data cannot tell: use rose at {new} on days of the new habit, but did not clearly \
             fall at {usual}. That looks like extra use, not use that moved."
        ),
        Verdict::CannotTell => format!(
            "The data cannot tell: the estimate is {shift}, but the readings fit both no shift and \
             the {at_least} kWh a day the plan set as success ({range})."
        ),
    };
    if verdict == Verdict::Worked && net.low > 0.0 {
        summary += &format!(
            " The two together rose by {:.2} kWh a day, so part of it is extra use.",
            net.kwh_per_day
        );
    } else if verdict == Verdict::Worked && net.high < 0.0 {
        summary += &format!(
            " The two together fell by {:.2} kWh a day, so part of it was saved, not moved.",
            -net.kwh_per_day
        );
    }

    let shown = |e: Estimate| Estimate {
        kwh_per_day: round(e.kwh_per_day, 3),
        low: round(e.low, 3),
        high: round(e.high, 3),
    };
    TrialVerdict {
        schema: SCHEMA_VERDICT,
        verdict,
        summary,
        usual_hours: usual.to_string(),
        new_hours: new.to_string(),
        first_day: terms.first_day,
        length_days: terms.length,
        at_least_kwh_per_day: at_least,
        moved: shown(moved),
        change_in_usual_hours: shown(usual_change),
        change_in_new_hours: shown(new_change),
        net_change: shown(net),
        pairs_compared: pairs.len(),
        pairs_planned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meter::Reading;

    const NOW: &str = "2026-11-26T18:40:27Z";

    fn now() -> Timestamp {
        NOW.parse().unwrap()
    }

    fn day(text: &str) -> Date {
        text.parse().unwrap()
    }

    fn query() -> TrialQuery {
        TrialQuery {
            usual: Hours::parse("20:00-23:00").unwrap(),
            instead: Hours::parse("03:00-06:00").unwrap(),
            at_least_kwh: 1.0,
            start: None,
        }
    }

    /// A home with an irregular evening of 3 kWh on average, `spread` up or down, from
    /// 1 September 2026 on. `edit` may change an hour's reading.
    fn home(days: usize, spread: f64, edit: impl Fn(Date, usize, f64) -> f64) -> Meter {
        let mut rng = Rng(7);
        let mut noise = move || (rng.next() >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0;
        let first = day("2026-09-01");
        Meter::from_days((0..days).map(|n| {
            let date = add_days(first, n).unwrap();
            let level = 1.0 + spread * noise();
            let hours = std::array::from_fn(|hour| {
                let base = if (20..23).contains(&hour) {
                    level
                } else {
                    0.2 + 0.05 * noise()
                };
                let kwh = edit(date, hour, base);
                Some(Reading {
                    kwh,
                    measured: true,
                })
            });
            (date, hours)
        }))
    }

    fn untouched(_: Date, _: usize, kwh: f64) -> f64 {
        kwh
    }

    /// The same home once the test is over, having done `evening` and `night` kWh more
    /// in each hour of the window on days of the new habit.
    fn after(plan: &TrialPlan, evening: f64, night: f64) -> Meter {
        let new: Vec<Date> = plan
            .days
            .iter()
            .filter(|d| d.habit == Habit::New)
            .map(|d| d.day)
            .collect();
        home(200, 0.5, move |date, hour, kwh| {
            if (20..23).contains(&hour) && new.contains(&date) {
                kwh + evening
            } else if (3..6).contains(&hour) && new.contains(&date.yesterday().unwrap()) {
                kwh + night
            } else {
                kwh
            }
        })
    }

    fn judged(plan: &TrialPlan, meter: &Meter) -> Result<TrialVerdict> {
        let text = serde_json::to_string(plan).unwrap();
        verdict(&text, meter, plan.ends_at.0)
    }

    #[test]
    fn hours_parse_and_print() {
        for (text, shown) in [
            ("20:00-23:00", "20:00-23:00"),
            ("3-6", "03:00-06:00"),
            ("22:00–24:00", "22:00-24:00"),
            ("23-2", "23:00-02:00"),
        ] {
            assert_eq!(Hours::parse(text).unwrap().to_string(), shown);
        }
        for bad in ["", "20", "20:30-23:00", "20-25", "5-5", "0-24", "a-b"] {
            assert!(Hours::parse(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn a_test_day_holds_both_runs_of_hours() {
        let span = |usual: &str, instead: &str| {
            let habit =
                Move::new(Hours::parse(usual).unwrap(), Hours::parse(instead).unwrap()).unwrap();
            let show = |h| {
                let (a, b) = habit.span(day("2026-11-26"), h).unwrap();
                format!("{}/{}", &a.rfc3339()[..16], &b.rfc3339()[..16])
            };
            (habit.cut, show(habit.usual), show(habit.instead))
        };
        // Evening to small hours: the following morning.
        assert_eq!(
            span("20-23", "3-6"),
            (
                13,
                "2026-11-26T20:00/2026-11-26T23:00".into(),
                "2026-11-27T03:00/2026-11-27T06:00".into()
            )
        );
        // Evening to midday: the same calendar day.
        assert_eq!(
            span("20-23", "13-16"),
            (
                6,
                "2026-11-26T20:00/2026-11-26T23:00".into(),
                "2026-11-26T13:00/2026-11-26T16:00".into()
            )
        );
        // A run across midnight stays whole.
        assert_eq!(span("22-1", "4-6").1, "2026-11-26T22:00/2026-11-27T01:00");
        assert!(
            Move::new(
                Hours::parse("20-23").unwrap(),
                Hours::parse("22-24").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn the_interval_matches_a_full_count_of_coin_results() {
        // Every sign pattern of seven differences, by hand: a value lies outside when at
        // most 2.5% of the patterns give a sum as extreme as the one observed.
        let d = [0.9, 1.4, -0.3, 0.8, 2.0, 0.1, 1.1];
        let p_above = |value: f64| {
            let sum = |swap: u32| -> f64 {
                (0..7)
                    .map(|i| (d[i] - value) * if swap >> i & 1 == 1 { -1.0 } else { 1.0 })
                    .sum()
            };
            (0..128).filter(|&s| sum(s) >= sum(0) - 1e-12).count() as f64 / 128.0
        };
        let (low, high) = SignFlip::new(7).interval(&d);
        assert!(p_above(low - 1e-6) <= TAIL && p_above(low + 1e-6) > TAIL);
        let mirrored = d.map(|x| -x);
        assert_eq!(SignFlip::new(7).interval(&mirrored), (-high, -low));
    }

    #[test]
    fn chance_alone_is_called_success_no_more_often_than_promised() {
        // Lopsided noise with rare spikes, like a car charged now and then.
        let mut rng = Rng(3);
        for pairs in [7, 14, 21] {
            let flip = SignFlip::new(pairs);
            let runs = 4000;
            let wrong = (0..runs)
                .filter(|_| {
                    let d: Vec<f64> = (0..pairs)
                        .map(|_| {
                            let size = if rng.below(8) == 0 {
                                10.0
                            } else {
                                rng.below(100) as f64 / 100.0
                            };
                            if rng.coin() { size } else { -size }
                        })
                        .collect();
                    flip.interval(&d).0 > 0.0
                })
                .count();
            let rate = wrong as f64 / f64::from(runs);
            assert!(rate < 0.033, "{pairs} pairs: {rate}");
        }
    }

    #[test]
    fn a_plan_splits_every_pair_and_can_be_rebuilt() {
        let plan = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();
        // 19:40: today's test day began at 13:00, so the first is tomorrow.
        assert_eq!(plan.first_day, day("2026-11-27"));
        assert_eq!(plan.day_starts_at, "13:00");
        assert_eq!(plan.days.len(), plan.length_days);
        assert!(plan.chance_of_answer_percent >= 80.0);
        for pair in plan.days.chunks(2) {
            assert_ne!(pair[0].habit, pair[1].habit);
        }
        let again = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();
        assert_eq!(
            serde_json::to_value(&plan).unwrap(),
            serde_json::to_value(&again).unwrap()
        );
        let other = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 2).unwrap();
        assert!(
            plan.days
                .iter()
                .zip(&other.days)
                .any(|(a, b)| a.habit != b.habit)
        );
    }

    #[test]
    fn a_test_that_cannot_answer_is_refused_with_what_could() {
        let mut small = query();
        small.at_least_kwh = 0.1;
        let err = plan_with_seed(&home(50, 0.9, untouched), &small, now(), 1).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message()
                .contains("The smallest shift it could settle here is about"),
            "{err}"
        );
        assert!(err.message().contains("more past days"), "{err}");

        let mut large = query();
        large.at_least_kwh = 9.0;
        let err = plan_with_seed(&home(86, 0.5, untouched), &large, now(), 1).unwrap_err();
        assert!(
            err.message().contains("cannot be moved out of those hours"),
            "{err}"
        );

        let err = plan_with_seed(&home(20, 0.5, untouched), &query(), now(), 1).unwrap_err();
        assert!(
            err.message().contains("complete days; at least 28"),
            "{err}"
        );

        let mut begun = query();
        begun.start = Some(day("2026-11-26"));
        let err = plan_with_seed(&home(86, 0.5, untouched), &begun, now(), 1).unwrap_err();
        assert!(err.message().contains("already begun"), "{err}");
    }

    #[test]
    fn verdicts_follow_what_the_home_did() {
        let plan = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();

        let moved = judged(&plan, &after(&plan, -0.6, 0.6)).unwrap();
        assert_eq!(moved.verdict, Verdict::Worked, "{}", moved.summary);
        assert!(
            moved.moved.low <= 1.8 && 1.8 <= moved.moved.high,
            "{moved:?}"
        );

        let nothing = judged(&plan, &after(&plan, 0.0, 0.0)).unwrap();
        assert_eq!(nothing.verdict, Verdict::DidNotWork, "{}", nothing.summary);

        // Night use added on top, with the evening unchanged: not a shift.
        let added = judged(&plan, &after(&plan, 0.0, 1.2)).unwrap();
        assert_eq!(added.verdict, Verdict::CannotTell, "{}", added.summary);
        assert!(added.summary.contains("extra use"), "{}", added.summary);

        // Evening use cut and not moved: it worked, and says what else happened.
        let saved = judged(&plan, &after(&plan, -0.9, 0.0)).unwrap();
        assert_eq!(saved.verdict, Verdict::Worked);
        assert!(
            saved.summary.contains("was saved, not moved"),
            "{}",
            saved.summary
        );
    }

    #[test]
    fn no_verdict_before_the_end_or_without_the_readings() {
        let plan = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();
        let text = serde_json::to_string(&plan).unwrap();
        let early = plan
            .ends_at
            .0
            .checked_sub(jiff::SignedDuration::from_secs(1))
            .unwrap();
        let err = verdict(&text, &home(200, 0.5, untouched), early).unwrap_err();
        assert!(err.retryable() && err.message().contains("until"), "{err}");

        let err = verdict(&text, &home(95, 0.5, untouched), plan.ends_at.0).unwrap_err();
        assert!(
            err.retryable() && err.message().contains("does not reach"),
            "{err}"
        );
    }

    #[test]
    fn a_plan_edited_afterwards_is_refused() {
        let plan = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();
        let meter = after(&plan, -0.6, 0.6);
        let original = serde_json::to_value(&plan).unwrap();
        let edits: [(&str, serde_json::Value); 5] = [
            ("at_least_kwh_per_day", 0.5.into()),
            ("new_hours", "02:00-05:00".into()),
            ("first_day", "2026-11-29".into()),
            ("seed", "2".into()),
            ("length_days", 28.into()),
        ];
        for (field, value) in edits {
            let mut edited = original.clone();
            assert_ne!(edited[field], value, "{field}");
            edited[field] = value;
            let err = verdict(
                &edited.to_string(),
                &meter,
                "2027-06-01T00:00:00Z".parse().unwrap(),
            )
            .unwrap_err();
            assert!(err.message().contains("changed after"), "{field}: {err}");
        }
        let mut swapped = original;
        let first = swapped["days"][0]["habit"].clone();
        swapped["days"][0]["habit"] = swapped["days"][1]["habit"].clone();
        swapped["days"][1]["habit"] = first;
        assert!(verdict(&swapped.to_string(), &meter, plan.ends_at.0).is_err());
    }

    #[test]
    fn pairs_with_a_missing_hour_are_left_out_whole() {
        let plan = plan_with_seed(&home(86, 0.5, untouched), &query(), now(), 1).unwrap();
        let full = after(&plan, -0.6, 0.6);
        let gap = plan.days[3].day;
        let days = (0..200)
            .map(|n| add_days(day("2026-09-01"), n).unwrap())
            .map(|date| {
                let hours = std::array::from_fn(|h| {
                    let kwh = full.measured(date, h as i8).unwrap();
                    Some(Reading {
                        kwh,
                        measured: !(date == gap && h == 21),
                    })
                });
                (date, hours)
            });
        let doc = judged(&plan, &Meter::from_days(days)).unwrap();
        assert_eq!(doc.pairs_compared, doc.pairs_planned - 1);
    }
}
