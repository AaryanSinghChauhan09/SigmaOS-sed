# SigmaOS-sed Component Wiki

sed stream editor: BRE/ERE scripts, s/// flags, line addressing, hold space, branches

## Overview

SigmaOS-sed is a SigmaOS component. **Language:** rust · **Tier:** 3 · **Stability:** beta

**Provides:** `sigmaos-sed`, `sed`

**Depends on:** (none)

**License:** GPL-3.0-or-later · **Maturity:** Implemented

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

Run the build/test/lint gates before committing:

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

See `AGENTS.md` and `COMPONENT.toml` for the full contract and agent rules.

## Debian-Track Readiness (Debian/Mint-style stability)

`sigmaos-sed` must remain a faithful sed for Debian-track packaging scripts:

- [ ] Signed `.deb` publish into `trixie-sigmaos` via `SigmaOS-pkgs-deb/scripts/publish-deb.sh` (maintainer GPG key `SIGMAOS_DEB_SIGN_KEY` from CI secrets).
- [ ] Repo served over HTTPS at `SIGMAOS_DEB_REPO_URL`; referenced when building the Debian live image.
- [ ] Installed-system verification on clean trixie: `apt install sigmaos-sed`; `piuparts` install/upgrade and `autopkgtest` smoke green in CI.
- [ ] sed behavior matches Debian `sed` (BRE/ERE, `s///` flags, line addressing, exit codes) on Debian point releases.

## Maintenance & R&D (Debian-like stability)

- Track Debian `sed` stable releases and backport safe stream-editing semantics compatible with SigmaOS identity.
- Maintain a compatibility matrix: every sed command/flag vs. Debian reference behavior, with exit-code/stderr fidelity notes.
- Regression watch: run sed tests on every Debian point release in CI; record results in `wiki/Regression-matrix.md`.
- Research: reproducible sed binary builds for bit-identical output across rebuilds.

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation details are established from the component repository's source, CI, and release evidence.*
