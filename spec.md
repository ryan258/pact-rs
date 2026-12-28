# Feature: pact-rs

## Goal
One small command that says what changed in `~/Projects`, what's next, and what Git is waiting on. It's the used part of `pact` (Python), rebuilt in Rust without the planning half.

## Who uses it, when
Ryan, sitting down to work or coming back after days away, with nothing to remember.

## Constraints
- Rust standard library and the installed `git` only. No other packages.
- Local and single-user. The page listens on this Mac only.
- Reads projects without changing them. The one exception is Pull, Push and Sync on the Git page, on Ryan's click.
- Old `pact` and its saved data stay untouched.

## Requirements
- `pact-rs`: what changed since the last look, then the Next line from every `NEXT.md`.
- `pact-rs closer`: where matching projects are, their Git state and full next step.
- `pact-rs git`: only checkouts with something to push, pull or commit.
- `pact-rs page`: the live Git status page, until Control-C.

## Acceptance Criteria
1. WHEN `pact-rs` runs twice, the second run SHALL report only what changed between the two.
2. IF a checkout can't be read, THEN the system SHALL name it and keep its last good record.
3. WHEN words are given, the system SHALL show each project whose path or next step holds all of them, and exit 1 if none do.
4. `pact-rs git` and the page SHALL give the same push, pull and uncommitted counts as old `pact`.
5. WHEN Pull is clicked, the system SHALL only fast-forward. Diverged work and unsaved edits SHALL stay as they are.
6. WHEN Push is confirmed, the system SHALL send exactly the commits shown, never force, and refuse if the checkout changed since.
7. IF a request lacks the page's token or local address, THEN the system SHALL refuse it.

## Out of Scope
- Dashboard, daily plans, strategy, wizard, alignment, reviews, status marks, activity charts.
- A background server. The page lives as long as its Terminal tab.
- Changes in folders that aren't Git checkouts, apart from their `NEXT.md`.
- Committing, publishing new branches, or resolving conflicts.

## Finish line
v1 = all seven criteria pass. **Finished:** met and accepted by Ryan on 2026-12-28. New ideas go to `me/sparks.md`; a v2 gets its own spec.
