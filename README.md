# vatio

Spain's electricity prices and grid status in your terminal, for people and for AI agents.
One binary, no API key.

```console
$ vatio cheapest 3h
Cheapest 3h on PVPC · searched Thu 26 Nov 21:10 → Fri 27 Nov 24:00 · €/kWh, energy term before taxes

  ★ Fri 27 Nov 00:00–03:00   0.10881 €/kWh   starts in 2h50m

  Starting now (21:10–00:10) would average 0.15123 €/kWh.
  Waiting saves 0.04242 €/kWh (28.0%).
  Source: Red Eléctrica de España (REData) · updated Wed 25 Nov 20:46
```

(The figures in this README are examples.)

## Commands

| Command | Answers |
|---|---|
| `vatio now` | What does electricity cost right now, and is that low, mid or high for today? |
| `vatio prices [today\|tomorrow\|YYYY-MM-DD]` | Every price of a day, with min, mean and max. |
| `vatio cheapest <duration>` | When should I run something that takes this long? |
| `vatio outlook <duration>` | Which day and hour is cheapest over the next several days? Days not published yet are estimated. |
| `vatio grid` | How much is Spain consuming right now, and how renewable is the mix? |
| `vatio trial plan` / `verdict` | Does running something at other hours really move my home's use? |
| `vatio price-setter <YYYY-MM-DD>` | Which bid set the wholesale price in each quarter-hour? For days at least 90 days ago. |
| `vatio mcp` | The same answers, except `price-setter`, as tools for an AI agent (MCP over stdio). |
| `vatio schema [name]` | JSON Schemas of everything the tool outputs. |

Add `--json` to any of them for machine-readable output. `now`, `prices` and `cheapest`
also take `--market spot`, for the wholesale day-ahead price instead of the regulated
household price (PVPC).

```console
$ vatio now
PVPC now · Thu 26 Nov 21:10 · €/kWh, energy term before taxes

  0.19000 €/kWh  mid for today  (12 of 24, 1 = cheapest; until 22:00)
  next 22:00  0.15352 ↓

  today: min 0.10426 at 01:00  ·  mean 0.19000  ·  max 0.27574 at 17:00
  Source: Red Eléctrica de España (REData) · updated Wed 25 Nov 20:46

$ vatio grid
Spain's grid · Thu 26 Nov 20:15

  Demand  38,261 MW at 20:05  ·  forecast 38,792  ·  scheduled 38,662
          today so far: peak 38,388 MW at 20:00  ·  low 38,261 MW at 20:05

  Generation on Tue 24 Nov (latest daily figures, provisional)  ·  808.1 GWh
  55.7% renewable  ·  111 g CO₂/kWh

    Wind                   257.7 GWh   31.9%  ██████████████████████
    Nuclear                145.8 GWh   18.0%  ████████████▌
    Combined-cycle gas     145.0 GWh   17.9%  ████████████▍
    Hydro                  122.5 GWh   15.2%  ██████████▌
    Solar PV                54.7 GWh    6.8%  ████▋
    ...
```

### The cheapest window

`vatio cheapest 3h` looks at every possible start between now and the end of published
prices, tomorrow included once it is out, and returns the run with the lowest average
price. It also tells you what starting right now would cost, so the answer is a decision
and not a table to read.

```sh
vatio cheapest 90m                    # durations: 3h, 90m, 2h30m, PT45M; a bare number is hours
vatio cheapest 2h --until 08:00       # must be finished by 08:00
vatio cheapest 4h --from 22:00 --top 3   # not before 22:00; list the three best
```

With `--from`, the comparison is with starting at that time instead of now. `--top`
lists the cheapest window, then the cheapest that does not overlap it, and so on.

The search is exact, not sampled. Prices are constant within each interval, so the best
window always starts or ends on an interval boundary, and those are the candidates
checked. That holds for hourly PVPC, for the quarter-hourly spot market, for durations
that are not a multiple of either, and across the 23- and 25-hour days when the clocks
change. The test suite checks it against trying every possible start.

### A fair test for one home

You move the water heater from 20:00 to 03:00. Did it work? Comparing the weeks before
with the weeks after mixes the change up with weather, holidays and visitors.
`vatio trial` flips a coin instead: the days are taken in pairs, one of each pair follows
the new hours, and your hourly meter file shows the difference.

```console
$ vatio trial plan meter.csv --usual 20:00-23:00 --instead 03:00-06:00 --at-least 1
Test: 03:00-06:00 instead of 20:00-23:00 · 14 days from Fri 27 Nov

  Fri 27 Nov  new hours    run it Sat 28 Nov 03:00–06:00
  Sat 28 Nov  usual hours  run it Sat 28 Nov 20:00–23:00
  ...

$ vatio trial verdict trial.json meter.csv      # after the last day
```

The verdict, on a real home from the data below with a 1.5 kWh load moved by the coin:

```console
It worked · 03:00-06:00 instead of 20:00-23:00 · 14 days from Fri 27 Nov

  1.37 kWh a day moved from 20:00-23:00 to 03:00-06:00 on days of the new habit (95% interval 0.87 to 1.97).

  kWh a day, new-habit days against usual days
    Moved                  +1.37   (+0.87 to +1.97)
    Use at 20:00-23:00     -1.17   (-2.31 to -0.18)
    Use at 03:00-06:00     +1.58   (+1.47 to +1.71)
    Both together          +0.41   (-0.69 to +1.37)

  7 of 7 pairs of days compared. Days count as the coin assigned them, followed or not.
```

- **The answer is one of three**: it worked, it did not work, or the data cannot tell.
  "Did not work" means the shift was smaller than `--at-least`, the smallest one you said
  you would call a success. Set it below what the appliance uses: a heater that uses 2 kWh
  on some days only moves less than 2 kWh on average.
- **The length comes from your home.** vatio replays the test on your past readings and
  picks the shortest of 2, 4, 6 or 8 weeks with at least an 80% chance of a definite
  answer. If none has it, it refuses and names the smallest shift it could settle. Homes
  are more irregular in some seasons, so the chance it states is the lower of two: over all
  your readings, and over the same dates a year ago, or the latest weeks if the file does
  not go back that far. A file covering the last year gives the best plan.
- **There is no peeking.** The verdict is refused until the test is over, because stopping
  on a good day makes chance look like success. A plan edited after the coins were flipped
  is refused too.
- **Days count as the coin assigned them**, followed or not. Skipped days make the test
  weaker, not unfair, so do not leave them out. This suits timers and automations.

The meter file is the hourly CSV that distributors and [Datadis](https://datadis.es) let
you download: columns `Fecha`, `Hora` and `Consumo_kWh` or `AE_kWh`, separated by
semicolons, commas or tabs. A file that cannot be read for certain is refused. It is read
on your computer and sent nowhere, and the supply code (CUPS) is never kept or shown.
With `--json` the two documents are `vatio.trial-plan/v1` and `vatio.trial-verdict/v1`.

The method was checked on [real readings from 5,196 homes](https://zenodo.org/records/7362094)
(GoiEner cooperative, CC BY 4.0), with shifts of 0.5, 1 and 2 kWh a day added to them and
every day followed:

| In the tests vatio agreed to run | Says it worked | Says it did not | Cannot tell |
|---|---|---|---|
| Nothing moved | 1% | 93% | 6% |
| Exactly the smallest shift that counts was moved | 93% | 2% | 5% |
| The same, with 3 in 10 days not followed | 58% | 15% | 27% |

Those tests ran in winter, when homes are most irregular. The plans stated a 93% chance of
an answer, and 93% was reached. Over tests starting all year round, in the homes with a
longer record, no season fell more than about 1 point short of what was stated.

A home meter gives one total per hour, so the test cannot say which appliance moved, and
it does not judge cuts in total use, which are too small against the daily variation to be
seen reliably.

### The outlook

Prices are published one day ahead, so `cheapest` cannot see past tomorrow.
`vatio outlook 3h` can: it searches the published days (today, and tomorrow once it is
out) together with an estimate for the five days after them, and says which is which.
This is its real output for the evening of 26 November 2026:

```console
$ vatio outlook 3h
Outlook for 3h on PVPC · searched Thu 26 Nov 22:30 → Wed 2 Dec 24:00 · €/kWh, energy term before taxes

    Thu 26 Nov  published  no room left for a 3h run
    Fri 27 Nov  published  03:00–06:00   0.19170 €/kWh
    Sat 28 Nov  estimated  12:00–15:00   0.05896 €/kWh
  ★ Sun 29 Nov  estimated  11:00–14:00   0.05155 €/kWh
    Mon 30 Nov  estimated  03:00–06:00   0.14956 €/kWh
    Tue 1 Dec   estimated  03:00–06:00   0.14956 €/kWh
    Wed 2 Dec   estimated  03:00–06:00   0.14956 €/kWh

  Best: Sun 29 Nov 11:00–14:00, estimated 0.05155 €/kWh, starts in 60h30m.
  Estimated: for each hour, the average of two means over days of the same kind (weekdays, Saturdays or Sundays), the last 4 and the last 12. It is vatio's own estimate, not Red Eléctrica's; published prices for a day arrive the evening before.
  Source: Red Eléctrica de España (REData) · updated Thu 26 Nov 20:46
```

Each line is the cheapest window inside that day, and the star marks the best of all;
the best window may also cross midnight, in which case only the `Best` line shows it.
Durations are written as for `cheapest`. The outlook is for PVPC only.

The estimate is plain on purpose. A day is a weekday (Monday to Friday), a Saturday or a
Sunday, with no holiday calendar. Each clock hour of an estimated day is priced at the
average of two means of that hour over published days of the same kind: one over the
last 4 and one over the last 12, which include the 4, counting today and tomorrow when
they are published. The figures marked `estimated` are vatio's own, not Red Eléctrica
data: look again once the day is published. Twelve Sundays reach twelve weeks back, so
the first run fetches up to 90 past days, in at most four requests; they are cached
like any other day, so later runs do not ask for them again.

In a backtest over 1,877 evenings (October 2021 to November 2026), choosing the day and
hour for a 3-hour run this way captured about 85% of the saving that perfect hindsight
would have, where running at a random time captures 0%. It was 93% over 2025 and 2026,
and between 65% and 90% in the four years before, when prices swung more from one day to
the next. It is an estimate from recent days, not a forecast of the weather or the
market.

### Who set the price

The wholesale price of each quarter-hour is set in an auction, by the bid that was accepted
only in part. OMIE, the market operator, publishes every bid with its unit's name 90 days
later. `vatio price-setter` finds the one at the margin:

```console
$ vatio price-setter 2026-08-05 --at 21:05
Who set the price · Wed 5 Aug 2026 · €/MWh, wholesale

  21:00–21:15    189.91   UGH. DUERO (DUER), selling

  The price is set by the bid that was accepted only in part.
  Names are OMIE's for the bidding unit, not its owner. Setting a price is how the
  auction works, not a sign of wrongdoing.
  Source: OMIE (operador del mercado ibérico de energía)
```

Without `--at` it lists the whole day. It names a bid only when the files show it:

- **One bid** set the price in 57% of quarter-hours in August 2026. In 30% several bids tied
  at the same price, and none of them is singled out.
- **The other 13% have no such bid.** In nearly all of those the link with France had room
  left, so both sides had one price and it was most likely set in France or beyond, where
  bids are not public. A `*` marks every quarter-hour that shared its price with France:
  even when a bid here is named, one there may have been at the margin too.
- **The setter can be a buyer**, such as a pumped-storage plant, or be in Portugal, which
  shares the auction.

This is a lookup, not a model. In every one of the 8,448 quarter-hours checked (January,
August and 1 to 26 September 2026), each part-accepted bid was at exactly the published
price. The first day asked for in a month downloads up to 110 MB; the rest of that month is
then kept in a small file. Days start on 1 October 2025, when the auction moved to
quarter-hours. It is not one of the MCP tools, because of the size of the download.

## Install

```sh
# macOS and Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Evarodenas/vatio/releases/latest/download/vatio-installer.sh | sh
# Windows
powershell -c "irm https://github.com/Evarodenas/vatio/releases/latest/download/vatio-installer.ps1 | iex"
# with a Rust toolchain
cargo install --locked vatio
```

These need a published [release](https://github.com/Evarodenas/vatio/releases). If that
page is empty, or to run the latest code, build from source with Rust 1.88 or later:

```sh
cargo install --locked --git https://github.com/Evarodenas/vatio
```

The binaries are built by GitHub Actions from the tagged commit, with a signed record of
it. To check a downloaded archive:
`gh attestation verify <archive> --repo Evarodenas/vatio`.

Shell completions: `vatio completions zsh > ~/.zfunc/_vatio` (also `bash`, `fish`,
`powershell`, `elvish`).

## For AI agents

### As an MCP server

`vatio mcp` serves seven tools over stdio: `get_current_price`, `get_prices`,
`find_cheapest_window`, `get_price_outlook`, `get_grid_status`, `plan_habit_trial` and
`judge_habit_trial`. All only read, except that `plan_habit_trial` saves its plan to a new
file. Each returns, as
structured content, the same document the matching command prints with `--json`, and
declares the same schema that `vatio schema` prints for it.

```sh
claude mcp add --transport stdio --scope user vatio -- vatio mcp
```

Claude Desktop, Cursor and other clients that read an `mcpServers` block:

```json
{
  "mcpServers": {
    "vatio": { "command": "vatio", "args": ["mcp"] }
  }
}
```

Claude Desktop needs the absolute path to the binary (`which vatio`).

In the MCP Registry's naming, this server is `mcp-name: io.github.Evarodenas/vatio`

### As a command

The JSON output is a contract:

- **One object per run on stdout**, each naming its own version in `schema`
  (`vatio.prices/v1`, `vatio.now/v1`, `vatio.cheapest/v1`, `vatio.outlook/v1`,
  `vatio.grid/v1`, `vatio.trial-plan/v1`, `vatio.trial-verdict/v1`,
  `vatio.price-setter/v1`; errors are `vatio.error/v1`).
  The schemas are committed under [`schema/`](schema) and a test fails if code and
  schema drift apart. From the first release on, fields are only ever added within a
  version, so ignore the ones you do not know.
- **Units are in the field names**: `eur_per_kwh`, `eur_per_mwh`, `actual_mw`,
  `co2_g_per_kwh`, `duration_minutes`.
- **Times are RFC 3339 with the Madrid offset** (`2026-10-25T02:00:00+02:00`), which is
  the only form that tells the two 02:00 hours of the autumn clock change apart.
  Intervals are `[start, end)`.
- **Every document made from published data lists its `sources`**: who published it, the
  request made, and when the publisher last updated it, which is null for OMIE's files
  because they do not say. The `trial` documents have none: their data is your meter file.
- **Errors are one JSON object on stderr**, stdout stays empty, and the exit code says
  what kind of failure it was.

```console
$ vatio prices tomorrow --json; echo "exit $?"
{"schema":"vatio.error/v1","error":{"code":"not_available","message":"PVPC prices for 2026-11-27 are not published yet","hint":"Red Eléctrica publishes next-day PVPC in the evening, around 20:45 to 20:50 Madrid time; ask again after that","retryable":true}}
exit 3
```

| Exit | `code` | Meaning | Retry? |
|---|---|---|---|
| 0 | | Success | |
| 1 | `internal` | Bug in vatio | no |
| 2 | `usage` | Bad argument: date, duration, flag | after fixing the input |
| 3 | `not_available` | The data is not published (yet) | later, when `retryable` is true |
| 4 | `network`, `upstream`, `blocked` | Could not get an answer from Red Eléctrica or OMIE | yes, see `retryable` |

## The data

Prices, demand and generation come from [REData](https://www.ree.es/en/apidatos), the
public API of Red Eléctrica de España, the Spanish grid operator. No registration, no
token. `price-setter` uses OMIE's files, described below, and `trial` your own meter file.

| | What it is | Resolution | Freshness |
|---|---|---|---|
| **PVPC** | The energy term of the regulated household tariff (2.0TD): the cost of energy plus the energy share of tolls and charges. Taxes are applied on top, and the power term is billed separately. | Hourly | Next day appears in the evening, around 20:45 to 20:50 Madrid time |
| **Spot** | Day-ahead wholesale market price for Spain. | 15 minutes (hourly for days before October 2025) | Next day appears between about 14:30 and 15:40 |
| **Demand** | Measured national demand, with the operator's forecast and the market schedule. | 5 minutes | About 10 minutes behind the clock |
| **Generation mix, CO₂** | Energy by technology, renewable share, emissions per kWh. National. | **Daily** | Latest completed day, revised for a couple of days |

Things worth knowing:

- **Prices are for the mainland (peninsular) system.** The Balearics, Canaries, Ceuta and
  Melilla are not covered yet.
- **The generation mix is not live.** REData publishes it per day, so `vatio grid` shows
  the most recent completed day and names it. Intraday mix needs Red Eléctrica's other
  API (ESIOS), which requires a personal token.
- **Red Eléctrica's bot protection refuses some valid requests at random.** vatio
  retries, and if it still cannot get through says `blocked`, so that it is not taken
  for a mistake in your request. Days already cached keep working.
- **Complete price days are cached** (`~/.cache/vatio`; `%LOCALAPPDATA%\vatio\cache` on
  Windows). A day that has ended is kept as it is. Today and tomorrow are checked again
  after an hour, in case Red Eléctrica corrects them, and the cached copy is used if
  that check cannot get through. So repeated calls are instant and cached days work
  offline. `--refresh` forces a new fetch.
- **What PVPC includes** follows the ministry's
  [description of the tariff](https://www.miteco.gob.es/en/energia/energia-electrica/electricidad/contratacion-suministro/precio-voluntario.html).

`price-setter` reads four public files of [OMIE](https://www.omie.es/en/file-access-list),
also without registration: the bids by unit, the unit names, the prices and the
interconnectors. They are cached beside the price days. OMIE adds a day to the month's file
about 90 days later; if the one asked for is not there yet, the file is not downloaded again
for an hour.

### Reusing the figures

vatio is an independent project. It is not affiliated with or endorsed by Red Eléctrica,
Redeia or OMIE, and uses none of their logos.

Red Eléctrica's [legal notice](https://www.ree.es/en/legal-notice) allows its data to be
reused for informational purposes provided the source is named and the date of the
latest update is given, and asks for written permission for commercial use. That is why
every output with its data carries both: the `Source … · updated …` line, and `name` and `updated_at`
in each entry of `sources` in JSON. If you republish a figure, keep them with it.

OMIE's [legal notice](https://www.omie.es/es/aviso-legal) lets its public information be used
freely as long as the original content is respected and OMIE is cited as the source.

## Not in scope

Deliberately left out, to keep the tool small: bill simulation and taxes, tariff
comparison, price forecasting from weather or market models (the outlook is a plain
average of recent days), device control, notifications, a hosted service, and
other countries. Candidates for later, in rough order: non-peninsular price zones,
allowed-hours masks for the window search (for example "only at night"), and intraday
generation through an optional ESIOS token.

## Development

```sh
cargo test                                         # unit tests + the real binary against local stand-ins for REData and OMIE
cargo clippy --all-targets --locked -- -D warnings
cargo fmt --check
```

Tests never touch the network. `VATIO_API_URL` and `VATIO_OMIE_URL` point the tool at
other servers and `VATIO_NOW` pins the clock (RFC 3339), which is how the end-to-end
tests are made deterministic. After changing an output type, regenerate the committed schemas:

```sh
for n in prices now cheapest outlook grid trial-plan trial-verdict price-setter error; do cargo run -q -- schema $n > schema/$n.json; done
```

Releases are built by [dist](https://github.com/axodotdev/cargo-dist); see
[RELEASING.md](RELEASING.md).

## Licence

Code: MIT or Apache-2.0, at your option. The data belongs to Red Eléctrica de España
and OMIE, and is reused under the terms described above.
