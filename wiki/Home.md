# SigmaOS-sed

sed stream editor: BRE/ERE scripts, s/// flags, line addressing, hold space, branches

## Overview

`SigmaOS-sed` — sed stream editor: BRE/ERE scripts, s/// flags, line addressing, hold space, branches. It follows the fleet-wide
engineering principles: single responsibility, fail-fast errors, secure
defaults, AAA-tested code, and SigmaOS identity only.

## Component Contract

See `COMPONENT.toml` for the machine-readable contract (`provides`,
`depends_on`, maturity). See `AGENTS.md` for agent/contributor rules.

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

- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet connector and registry
