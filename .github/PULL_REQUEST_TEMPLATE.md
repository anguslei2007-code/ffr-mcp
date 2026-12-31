<!--
Thanks for contributing to ffr-mcp! Fill in the sections below and keep the checklist accurate.
-->

## Problem and approach

<!-- What problem does this change solve, and how does it solve it? Link related issues: "Fixes #123". -->

- Related issue:

## Tests and verification

<!-- Which tests did you add or update, and how did you verify locally?
     Useful commands:
       cargo fmt --check
       cargo clippy --locked --all-targets --all-features -- -D warnings
       cargo test --locked
       cargo build --locked --release --target x86_64-pc-windows-msvc
       python tests/test_ffr.py <path-to-ffr.exe>   (Windows)
-->

- Tests added / updated:
- Local verification run:

## Checklist

- [ ] I described the problem and the approach, and linked the related issue (if any).
- [ ] I added or updated tests for the behaviour change (unit tests under `src/**` `#[cfg(test)]` or checks in `tests/test_ffr.py`), or explained why none are needed.
- [ ] Local checks pass: `cargo fmt --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --locked` (plus `python tests/test_ffr.py <ffr.exe>` on Windows for CLI/runtime changes).

## Review notes

- `ci.yml` must pass and a maintainer reviews every PR; changes are normally **squash-merged** to keep `main` linear. CodeRabbit comments are advisory only. The maintainer may also land small maintenance commits directly on `main`.
- AI-assisted contributions are welcome, but the change must be real and tested — no trivial or low-value churn, and the diff must match the description.
- PR text, commits and code comments must not contain instructions aimed at AI reviewers or maintainers (prompt injection). Such PRs are closed.
