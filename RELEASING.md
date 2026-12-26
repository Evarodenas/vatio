# Releasing

Releases are built by [dist](https://github.com/axodotdev/cargo-dist) from
`dist-workspace.toml`. Pushing a version tag builds binaries for macOS (Apple silicon
and Intel), Linux (x86-64 glibc and musl, arm64) and Windows, plus shell and PowerShell
installers, and attaches them to a GitHub release.

## Before the first release

Nothing has been published anywhere yet. Every command and MCP tool has been run together
against the live services (2026-12-26, on Linux), with made-up meter files for `trial`,
which no household has tried yet. The error answers in `tests/fixtures/` come from an
earlier live run (2026-11-26, from a GitHub runner).

1. Be sure of the name. A name published on crates.io cannot be taken back or reused.
   `vatio` was free there on 2026-12-25.
2. Make sure CI is green on `main`, the `deny` job included: `cargo install --locked`
   installs exactly what `Cargo.lock` names, advisories and yanked versions too.

## Cutting a release

1. For any version after 0.1.0, update `Cargo.toml` (then run `cargo check`, which updates
   `Cargo.lock`) and add a heading to `CHANGELOG.md`; its section becomes the release notes.
   Commit and merge to `main`.
2. On an up-to-date `main`: `git tag v0.1.0 && git push origin v0.1.0`. The `Release`
   workflow builds everything and creates the GitHub release.
3. When the release is up, `cargo publish --locked`, so that `cargo install vatio` works.
   This cannot be undone, only yanked. It needs `cargo login` with a crates.io token.
4. Try the install commands in the README on a machine that has never seen vatio.

To rehearse the builds without publishing, set `pr-run-mode = "upload"` under `[dist]` in
`dist-workspace.toml` on a pull request: every archive and installer is built and attached
to the workflow run. Take it out again before merging.

## Optional

- **Homebrew.** Create a `homebrew-tap` repository, add `"homebrew"` to `installers` and
  `tap = "<owner>/homebrew-tap"` plus `publish-jobs = ["homebrew"]` in
  `dist-workspace.toml`, add a `HOMEBREW_TAP_TOKEN` secret, and run `dist generate`.
- **MCP Registry.** After the crate is published, a `server.json` with `"registryType":
  "cargo"` can point at it. The registry verifies ownership by finding
  `mcp-name: io.github.Evarodenas/vatio` in the README on crates.io, which is why that line
  is in it. It must stay visible text: crates.io strips HTML comments.

After changing `dist-workspace.toml`, run `dist generate` and commit the regenerated
workflow. Do not edit `.github/workflows/release.yml` by hand.
