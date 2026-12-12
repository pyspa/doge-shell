---
name: doge-shell-validation
description: Use for doge-shell validation planning, smallest-test selection, 検証, 最小テスト, or cargo test selection. Chooses the narrowest cargo command from package names, task type, and crate boundaries.
---

# Doge Shell Validation

- [test-scope.md](../doge-shell-repo/references/test-scope.md) is the validation authority: iteration versus completion criteria, package commands, and the required checker for each changed path. Do not copy its table elsewhere.
- Run tests through `python3 scripts/cargo-test-summary.py <cargo test args>`; it keeps the full log on disk, prints counts and failures only, and exits 3 when no test ran.
- Start with the affected module or integration target; widen when the call path crosses module/crate boundaries or focused checks cannot prove the contract. Report the test count and the targets that actually ran.
- Never run `cargo test -p dsh`; the `dsh/` directory is the Cargo package `doge-shell`. Use [package-map.md](../doge-shell-repo/references/package-map.md) only when another package name is unknown.
- If subprocess or PTY tests are blocked by the environment, report the blocked validation separately. A passing library test does not prove process/PTY behavior.
- Run `./scripts/check.sh` only at the end of a staged design change or before release.
