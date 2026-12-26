//! Terminal output of a trial, for people. Styles as in [`crate::render`].

use std::fmt::Write as _;

use anstyle::{AnsiColor, Style};

use crate::{
    time::{LocalTime, madrid},
    trial::{Estimate, Habit, TrialPlan, TrialVerdict, Verdict},
};

const GREEN: Style = AnsiColor::Green.on_default().bold();
const RED: Style = AnsiColor::Red.on_default().bold();
const DIM: Style = Style::new().dimmed();
const BOLD: Style = Style::new().bold();

fn fmt(at: LocalTime, pattern: &str) -> String {
    at.0.to_zoned_datetime(madrid())
        .strftime(pattern)
        .to_string()
}

/// `saved` is where the plan was written, as the person typed it.
pub fn plan(doc: &TrialPlan, saved: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{BOLD}Test: {} instead of {}{BOLD:#} · {} days from {}\n",
        doc.new_hours,
        doc.usual_hours,
        doc.length_days,
        doc.first_day.strftime("%a %-d %b"),
    );
    for day in &doc.days {
        let (style, habit) = match day.habit {
            Habit::New => (GREEN, "new hours  "),
            Habit::Usual => (DIM, "usual hours"),
        };
        let _ = writeln!(
            out,
            "  {:<10}  {style}{habit}{style:#}  run it {}–{}",
            day.day.strftime("%a %-d %b").to_string(),
            fmt(day.run_from, "%a %-d %b %H:%M"),
            fmt(day.run_until, "%H:%M"),
        );
    }
    let _ = write!(
        out,
        "\n  Success means at least {} kWh a day moved. Chance of a definite answer: {:.0}%,\n  \
         if every day is followed.\n  \
         {DIM}From replaying the test on {} days of this home, {} to {}, with {:.2} kWh a day at {}.{DIM:#}\n\n  \
         Plan saved in {saved}. Keep it: the verdict needs it.\n  \
         After {}, download the meter file again and run:\n\n    \
         vatio trial verdict {saved} <METER_FILE>\n",
        doc.at_least_kwh_per_day,
        doc.chance_of_answer_percent,
        doc.history.complete_days,
        doc.history.from,
        doc.history.to,
        doc.history.usual_hours_kwh_per_day,
        doc.usual_hours,
        fmt(doc.ends_at, "%a %-d %b %H:%M"),
    );
    out
}

pub fn verdict(doc: &TrialVerdict) -> String {
    let (style, headline) = match doc.verdict {
        Verdict::Worked => (GREEN, "It worked"),
        Verdict::DidNotWork => (RED, "It did not work"),
        Verdict::CannotTell => (BOLD, "The data cannot tell"),
    };
    let mut out = format!(
        "{style}{headline}{style:#} · {} instead of {} · {} days from {}\n\n",
        doc.new_hours,
        doc.usual_hours,
        doc.length_days,
        doc.first_day.strftime("%a %-d %b"),
    );
    // The summary opens with the headline; what follows it is the explanation.
    let detail = doc.summary[headline.len()..].trim_start_matches([':', ' ']);
    let _ = writeln!(out, "  {detail}\n");
    let _ = writeln!(
        out,
        "  {DIM}kWh a day, new-habit days against usual days{DIM:#}"
    );
    for (label, e) in [
        ("Moved", doc.moved),
        (
            &format!("Use at {}", doc.usual_hours),
            doc.change_in_usual_hours,
        ),
        (
            &format!("Use at {}", doc.new_hours),
            doc.change_in_new_hours,
        ),
        ("Both together", doc.net_change),
    ] as [(&str, Estimate); 4]
    {
        let _ = writeln!(
            out,
            "    {label:<20} {:>+7.2}   {DIM}({:+.2} to {:+.2}){DIM:#}",
            e.kwh_per_day, e.low_kwh_per_day, e.high_kwh_per_day
        );
    }
    let _ = writeln!(
        out,
        "\n  {} of {} pairs of days compared. Days count as the coin assigned them, followed or not.",
        doc.pairs_compared, doc.pairs_planned
    );
    out
}
