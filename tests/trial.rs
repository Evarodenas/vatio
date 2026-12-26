//! End-to-end tests of `trial`: the real binary, from meter file to verdict.

use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

use jiff::{ToSpan, civil::Date};
use serde_json::{Value, json};

/// 19:40 in Madrid on Thursday 26 November 2026.
const NOW: &str = "2026-11-26T18:40:27Z";
const AFTER: &str = "2027-02-15T09:00:00Z";
const CUPS: &str = "ES0000000000000000XX";
const PLAN: [&str; 6] = [
    "--usual",
    "20:00-23:00",
    "--instead",
    "03:00-06:00",
    "--at-least",
    "1",
];

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vatio-trial-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A Datadis-style file up to `last`: 3 kWh or so every evening, of which `moved`
    /// goes to the next small hours after each date in `new_days`.
    fn meter(&self, name: &str, last: &str, new_days: &[Date], moved: f64) {
        let mut text = String::from("cups;fecha;hora;consumo_kWh;metodoObtencion\n");
        let first: Date = "2026-08-01".parse().unwrap();
        let last: Date = last.parse().unwrap();
        for (n, date) in first.series(1.day()).take_while(|d| *d <= last).enumerate() {
            // Even enough that the verdict is the same however the coins fall.
            let evening = 0.9 + 0.02 * (n * 7 % 9) as f64;
            for hour in 0..24 {
                let kwh = match hour {
                    20..23 if new_days.contains(&date) => evening - moved / 3.0,
                    20..23 => evening,
                    3..6 if new_days.contains(&date.yesterday().unwrap()) => 0.2 + moved / 3.0,
                    _ => 0.2,
                };
                let kwh = format!("{kwh:.3}").replace('.', ",");
                text += &format!(
                    "{CUPS};{};{:02}:00;{kwh};Real\n",
                    date.strftime("%Y/%m/%d"),
                    hour + 1
                );
            }
        }
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn command(&self, now: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vatio"));
        cmd.current_dir(&self.0)
            .env("VATIO_NOW", now)
            // Nothing here may touch the network.
            .env("VATIO_API_URL", "http://127.0.0.1:9");
        cmd
    }

    fn run(&self, now: &str, args: &[&str]) -> (i32, String, String) {
        let out = self.command(now).args(args).output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn new_days(plan: &Value) -> Vec<Date> {
    let days = plan["days"].as_array().unwrap();
    days.iter()
        .filter(|d| d["habit"] == "new")
        .map(|d| d["day"].as_str().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn from_meter_file_to_verdict() {
    let home = Home::new("cli");
    home.meter("past.csv", "2026-11-24", &[], 0.0);
    let args = [&["trial", "plan", "past.csv"][..], &PLAN].concat();

    let (code, human, err) = home.run(NOW, &args);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(human.contains("Plan saved in trial.json"), "{human}");
    assert!(human.contains("Fri 27 Nov"), "{human}");

    let saved = std::fs::read_to_string(home.0.join("trial.json")).unwrap();
    assert!(!saved.contains(CUPS) && !human.contains(CUPS));
    let plan: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(plan["schema"], "vatio.trial_plan/v1");
    let new = new_days(&plan);
    assert_eq!(new.len() as u64 * 2, plan["length_days"].as_u64().unwrap());

    // Flipping the coins again over a plan already made is refused, and changes nothing.
    let (code, out, err) = home.run(NOW, &args);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("already exists"), "{err}");
    let kept = std::fs::read_to_string(home.0.join("trial.json")).unwrap();
    assert_eq!(kept, saved);

    // Before the end: come back later, whatever the file says.
    home.meter("after.csv", "2027-02-10", &new, 1.8);
    let judge = ["trial", "verdict", "trial.json", "after.csv", "--json"];
    let (code, out, err) = home.run("2026-11-30T09:00:00Z", &judge);
    assert_eq!((code, out.as_str()), (3, ""));
    let err: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(err["error"]["code"], "not_available");
    assert_eq!(err["error"]["retryable"], true);

    let (code, out, _) = home.run(AFTER, &judge);
    assert_eq!(code, 0);
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["schema"], "vatio.trial_verdict/v1");
    assert_eq!(doc["verdict"], "worked", "{out}");
    let moved = doc["moved"]["kwh_per_day"].as_f64().unwrap();
    assert!((moved - 1.8).abs() < 0.3, "{moved}");

    let (_, human, _) = home.run(AFTER, &judge[..4]);
    assert!(human.starts_with("It worked"), "{human}");

    // The habit was assigned but nothing changed.
    home.meter("idle.csv", "2027-02-10", &[], 0.0);
    let idle = ["trial", "verdict", "trial.json", "idle.csv", "--json"];
    let (_, out, _) = home.run(AFTER, &idle);
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["verdict"], "did_not_work", "{out}");
}

#[test]
fn bad_input_is_a_usage_error_and_saves_no_plan() {
    let home = Home::new("usage");
    home.meter("past.csv", "2026-11-24", &[], 0.0);
    std::fs::write(home.0.join("other.csv"), "a;b\n1;2\n").unwrap();
    let with = |file: &'static str, usual: &'static str, at_least: &'static str| {
        vec![
            "trial",
            "plan",
            file,
            "--usual",
            usual,
            "--instead",
            "03-06",
            "--at-least",
            at_least,
        ]
    };
    for (args, expected) in [
        (
            with("absent.csv", "20-23", "1"),
            "cannot read the meter file",
        ),
        (with("other.csv", "20-23", "1"), "no date column"),
        (with("past.csv", "20:30-23", "1"), "whole hours"),
        (with("past.csv", "05-08", "1"), "overlap"),
        (with("past.csv", "20-23", "0"), "between 0.01"),
        (with("past.csv", "20-23", "nan"), "between 0.01"),
        (with("past.csv", "20-23", "5"), "cannot be moved out"),
        (
            vec!["trial", "verdict", "other.csv", "past.csv"],
            "not a saved test plan",
        ),
    ] {
        let (code, out, err) = home.run(NOW, &args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}");
        assert!(err.contains(expected), "{args:?}: {err}");
    }
    assert!(!home.0.join("trial.json").exists());
}

#[test]
fn an_agent_can_plan_and_judge() {
    let home = Home::new("mcp");
    home.meter("past.csv", "2026-11-24", &[], 0.0);
    let path = |name: &str| home.0.join(name).display().to_string();
    let call = |now: &str, name: &str, arguments: Value| -> Value {
        let mut child = home
            .command(now)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for request in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}}),
        ] {
            writeln!(stdin, "{request}").unwrap();
        }
        let reply = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
            .find(|reply| reply["id"] == 2)
            .unwrap();
        drop(stdin);
        child.wait().unwrap();
        reply["result"].clone()
    };

    let arguments = json!({
        "meter_files": [path("past.csv")], "usual_hours": "20:00-23:00",
        "new_hours": "03:00-06:00", "at_least_kwh_per_day": 1.0, "save_to": path("plan.json"),
    });
    let planned = call(NOW, "plan_habit_trial", arguments);
    assert_eq!(planned["isError"], false, "{planned}");
    let plan = &planned["structuredContent"];
    let saved: Value =
        serde_json::from_slice(&std::fs::read(home.0.join("plan.json")).unwrap()).unwrap();
    assert_eq!(plan, &saved);

    home.meter("after.csv", "2027-02-10", &new_days(plan), 1.8);
    let arguments = json!({"plan_file": path("plan.json"), "meter_files": [path("after.csv")]});
    let early = call(NOW, "judge_habit_trial", arguments.clone());
    assert_eq!(early["isError"], true);
    let judged = call(AFTER, "judge_habit_trial", arguments);
    assert_eq!(judged["structuredContent"]["verdict"], "worked", "{judged}");
}
