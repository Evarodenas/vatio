# Changelog

All notable changes are recorded here. The JSON output, the exit codes and the MCP tool
names are part of the public interface and follow semantic versioning with the rest.

## 0.1.0

First version.

- `now`, `prices`, `cheapest` and `grid` commands over Red Eléctrica's public REData API,
  with no API key.
- Exact cheapest-window search at the data's own resolution, across today and tomorrow,
  with an earliest start, a deadline, and a comparison with starting now.
- `--json` output with versioned schemas (`vatio schema`), structured errors on stderr
  and documented exit codes.
- `outlook` command: the cheapest window over the next several days. It searches the
  published prices together with vatio's own estimate for the five days after them (for
  each hour, the average of two means over days of the same kind, weekdays, Saturdays or
  Sundays: the last 4 and the last 12) and labels every day as published or estimated.
  New document `vatio.outlook/v1`.
- `trial plan` and `trial verdict` commands: a fair test of whether running something at
  other hours moves a home's use. A coin picks the days, the home's own past sets the
  length, and its hourly meter file gives the verdict: worked, did not work, or cannot
  tell. New documents `vatio.trial-plan/v1` and `vatio.trial-verdict/v1`.
- `price-setter` command: which bid set Spain's wholesale price in each quarter-hour of a
  day at least 90 days ago, read from the bids OMIE publishes. It says so when several bids
  tied or when the price was most likely set beyond the French border. New document
  `vatio.price-setter/v1`.
- Built-in MCP server (`vatio mcp`) with seven tools that return the same documents as the
  commands.
- On-disk cache of complete price days. Ended days are kept; today and tomorrow are
  rechecked after an hour. Cached days work offline.
- Retries and a distinct `blocked` error for Red Eléctrica's bot protection.

The Rust library inside the crate is not a stable interface yet.
