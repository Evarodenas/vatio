//! `price-setter` end to end: the real binary against a local stand-in for OMIE.

use std::{
    io::{Cursor, Write},
    process::{Command, Output},
};

use serde_json::Value;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::query_param};
use zip::write::SimpleFileOptions;

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A line of the bid header file: fixed width, Latin-1.
fn header(unit: &str, name: &str, country: u8) -> Vec<u8> {
    let line = format!(
        "{:>10}{:>5}{unit:<7}{name:<30}VO{:>17}{:>7}{country:>2}20260804120000\r\n",
        1, 0, "0.000", "100.0"
    );
    line.chars().map(|c| c as u8).collect()
}

const DAY: &str = "2026-08-05";
/// Five quarter-hours that differ, then the rest of the day like the first.
/// 1 one bid, 2 a tie, 3 no bid and France open, 4 a complex order, 5 a split market.
fn price(period: u32) -> (&'static str, &'static str) {
    match period {
        2 => ("50", "50"),
        3 => ("40.5", "40.5"),
        4 => ("80", "80"),
        5 => ("30", "70"),
        _ => ("60", "60"),
    }
}

fn bids() -> Vec<u8> {
    let mut out = String::from(
        "OMIE - Mercado de electricidad;Fecha Emisi\n\nPeriodo;Fecha;Pais;Unidad;Tipo Oferta;Potencia;Precio;O/C;Tipo;\n",
    );
    let mut row = |n: u32, rest: &str| {
        out += &format!(
            "H{}Q{};05/08/2026;{rest};\r\n",
            (n - 1) / 4 + 1,
            (n - 1) % 4 + 1
        );
    };
    for n in 1..=96 {
        match n {
            2 => {
                for unit in ["AAA", "BBB"] {
                    row(n, &format!("MI;{unit};C;10,0;50,00;O;S"));
                    row(n, &format!("MI;{unit};C;4,0;50,00;C;S"));
                }
            }
            3 => {
                row(n, "MI;AAA;V;10,0;40,00;O;S");
                row(n, "MI;AAA;V;10,0;40,00;C;S");
            }
            4 => {
                row(n, "MI;GAS;V;100,0;1,00;O;C02");
                row(n, "MI;GAS;V;50,0;80,00;O;C02");
                row(n, "MI;GAS;V;120,0;80,00;C;C02");
            }
            5 => {
                row(n, "ES;AAA;V;10,0;70,00;O;S");
                row(n, "ES;AAA;V;3,0;70,00;C;S");
                row(n, "PT;PTU;V;10,0;30,00;O;S");
                row(n, "PT;PTU;V;3,0;30,00;C;S");
            }
            _ => {
                row(n, "MI;PTU;V;1.200,0;60,00;O;S");
                row(n, "MI;PTU;V;1.000,5;60,00;C;S");
            }
        }
    }
    out.into_bytes()
}

struct Env {
    server: MockServer,
    cache: std::path::PathBuf,
}

impl Env {
    async fn new(name: &str) -> Self {
        let cache =
            std::env::temp_dir().join(format!("vatio-setter-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        Self {
            server: MockServer::start().await,
            cache,
        }
    }

    /// Serve a file, expecting it to be asked for `times` times.
    async fn file(&self, name: &str, bytes: Vec<u8>, times: u64) {
        Mock::given(query_param("filename", name))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .expect(times)
            .mount(&self.server)
            .await;
    }

    async fn small_files(&self, off_by: u32) {
        let prices: String = (1..=96)
            .map(|n| {
                let (pt, es) = price(n + off_by);
                format!("2026;08;05;{n};{pt};{es};\r\n")
            })
            .collect();
        self.file(
            "marginalpdbc_20260805.1",
            format!("MARGINALPDBC;\r\n{prices}*\r\n").into_bytes(),
            1,
        )
        .await;
        let links: String = (1..=96)
            .map(|n| {
                let free = if n == 3 { "-681,0" } else { "0" };
                format!(
                    "H{}Q{};05/08/2026;3;-1.800,0;-1.119,0;{free};3.330,0;0;4.449,0;\r\n",
                    (n - 1) / 4 + 1,
                    (n - 1) % 4 + 1
                )
            })
            .collect();
        self.file("capacidad_inter_pbc_20260805.1", links.into_bytes(), 1)
            .await;
    }

    async fn month(&self) {
        let headers = [
            header("AAA", "CENTRAL AÑIL", 1),
            header("BBB", "BBB", 1),
            header("GAS", "CICLO", 1),
            header("PTU", "RIO", 2),
        ]
        .concat();
        self.file("cab_202608.zip", zip_of(&[("CAB_20260805.1", &headers)]), 1)
            .await;
        // A corrected version replaces the first one.
        let curves = zip_of(&[
            ("curva_pbc_uof_20260805.2", &bids()),
            ("curva_pbc_uof_20260805.1", b"superseded"),
        ]);
        self.file("curva_pbc_uof_202608.zip", curves, 1).await;
    }

    async fn run(&self, args: &[&str]) -> Output {
        self.run_at("2026-12-25T12:00:00Z", args).await
    }

    async fn run_at(&self, now: &str, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vatio"));
        command
            .args(args)
            .env("VATIO_OMIE_URL", self.server.uri())
            .env("VATIO_CACHE_DIR", &self.cache)
            .env("VATIO_NOW", now)
            .env_remove("VATIO_NO_CACHE");
        tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

fn json(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn names_a_bid_only_when_the_files_single_it_out() {
    let env = Env::new("outcomes").await;
    env.small_files(0).await;
    env.month().await;
    let doc = json(&env.run(&["price-setter", DAY, "--json"]).await);
    assert_eq!(doc["schema"], "vatio.price-setter/v1");
    assert_eq!(
        doc["counts"],
        serde_json::json!({"one_bid": 94, "several_bids": 1, "no_bid": 1})
    );
    assert_eq!(doc["warnings"], serde_json::json!([]));
    assert_eq!(
        (&doc["market"], &doc["area"], &doc["timezone"]),
        (&"spot".into(), &"peninsula".into(), &"Europe/Madrid".into())
    );
    let datasets: Vec<&Value> = (0..4).map(|n| &doc["sources"][n]["dataset"]).collect();
    assert_eq!(datasets, ["prices", "interconnectors", "bids", "units"]);
    assert!(
        doc["sources"][2]["url"]
            .as_str()
            .unwrap()
            .contains("curva_pbc_uof")
    );
    assert_eq!(doc["sources"][0]["updated_at"], Value::Null);
    let at = |n: usize| &doc["intervals"][n - 1];

    assert_eq!(at(1)["start"], "2026-08-05T00:00:00+02:00");
    assert_eq!(at(1)["eur_per_mwh"], 60.0);
    assert_eq!(at(1)["eur_per_kwh"], 0.06);
    assert_eq!(
        at(1)["bids"],
        serde_json::json!([{"unit": "PTU", "name": "RIO", "country": "portugal", "side": "sale",
            "offered_mw": 1200.0, "accepted_mw": 1000.5, "complex": false}])
    );
    assert_eq!(at(2)["outcome"], "several_bids");
    assert_eq!(at(2)["bids"][0]["side"], "purchase");
    assert_eq!(
        (&at(3)["outcome"], &at(3)["shared_with_france"]),
        (&"no_bid".into(), &true.into())
    );
    // The gas plant's second step, 20 of 50 MW.
    assert_eq!(
        (
            &at(4)["bids"][0]["accepted_mw"],
            &at(4)["bids"][0]["complex"]
        ),
        (&20.0.into(), &true.into())
    );
    // Split from Portugal: Spain's price and Spain's bid only.
    assert_eq!(
        (&at(5)["eur_per_mwh"], &at(5)["shared_with_portugal"]),
        (&70.0.into(), &false.into())
    );
    assert_eq!(at(5)["bids"][0]["name"], "CENTRAL AÑIL");

    // The second question is answered from the cache: every file was expected once.
    let out = env.run(&["price-setter", DAY, "--at", "00:20"]).await;
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("00:15–00:30     50.00   tied: CENTRAL AÑIL (AAA) and BBB\n"),
        "{text}"
    );
    assert!(out.stderr.is_empty(), "no download was needed");
    assert!(
        json(&env.run(&["price-setter", DAY, "--json"]).await)["sources"][3]["cached"]
            .as_bool()
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_disagree_name_nobody() {
    let env = Env::new("disagree").await;
    env.small_files(1).await; // prices one quarter-hour out of step with the bids
    env.month().await;
    let doc = json(&env.run(&["price-setter", DAY, "--json"]).await);
    assert_eq!(doc["intervals"][0]["bids"], serde_json::json!([]));
    assert!(
        doc["warnings"][0]
            .as_str()
            .unwrap()
            .contains("not at the published price")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn days_without_an_answer_are_refused_before_any_download() {
    let env = Env::new("refused").await; // serves nothing: a request would be a 404
    let error = |out: Output| -> Value {
        assert!(out.stdout.is_empty());
        serde_json::from_slice(&out.stderr).unwrap()
    };
    let recent = env.run(&["price-setter", "2026-09-27", "--json"]).await;
    assert_eq!(recent.status.code(), Some(3));
    assert_eq!(error(recent)["error"]["retryable"], true);
    let old = env.run(&["price-setter", "2025-09-30", "--json"]).await;
    assert_eq!(old.status.code(), Some(3));
    assert_eq!(error(old)["error"]["retryable"], false);
    let bad = env
        .run(&["price-setter", DAY, "--at", "9pm", "--json"])
        .await;
    assert_eq!(bad.status.code(), Some(2));
    assert_eq!(env.server.received_requests().await.unwrap().len(), 0);
}

/// OMIE adds a day to the month's file some time after its 90 days are over.
#[tokio::test(flavor = "multi_thread")]
async fn a_day_not_in_the_file_yet_is_not_downloaded_again_for_an_hour() {
    let env = Env::new("edge").await;
    let day = "2026-08-06";
    let prices: String = (1..=96)
        .map(|n| format!("2026;08;06;{n};60;60;\r\n"))
        .collect();
    let links: String = (0..96)
        .map(|n| {
            format!(
                "H{}Q{};06/08/2026;3;-1.800,0;-1.119,0;0;3.330,0;0;4.449,0;\r\n",
                n / 4 + 1,
                n % 4 + 1
            )
        })
        .collect();
    let prices = format!("MARGINALPDBC;\r\n{prices}*\r\n");
    env.file("marginalpdbc_20260806.1", prices.into_bytes(), 1)
        .await;
    env.file("capacidad_inter_pbc_20260806.1", links.into_bytes(), 1)
        .await;
    let headers = header("PTU", "RIO", 2);
    env.file("cab_202608.zip", zip_of(&[("CAB_20260805.1", &headers)]), 2)
        .await;
    let curves = zip_of(&[("curva_pbc_uof_20260805.1", &bids())]);
    env.file("curva_pbc_uof_202608.zip", curves, 2).await;

    // Three requests in the hour are one download, and only the first announces it.
    for (minute, announced) in [("00", true), ("01", false), ("59", false)] {
        let now = format!("2026-11-04T12:{minute}:00Z");
        let out = env.run_at(&now, &["price-setter", day]).await;
        assert_eq!(out.status.code(), Some(3));
        let text = String::from_utf8(out.stderr).unwrap();
        assert!(text.contains("not published yet"), "{text}");
        assert_eq!(text.contains("Fetching"), announced, "{text}");
    }
    // Later it is worth looking again: the file was expected twice.
    let later = env
        .run_at("2026-11-04T13:00:00Z", &["price-setter", day])
        .await;
    assert_eq!(later.status.code(), Some(3));
}
