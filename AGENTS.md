# pact-rs

Ryan's local, single-user command for `~/Projects`. [spec.md](spec.md) is the contract. Change it before adding behavior, and keep it to one screen.

- Rust standard library and the installed `git` only.
- Read projects without changing them. Only the page's Pull, Push and Sync may, on Ryan's click: fast-forward only, exactly the confirmed commits, never force, commit, stash or publish a branch.
- Never test Pull, Push or Sync on real checkouts. `tests/spec.rs` builds throwaway ones.
- Keep the last good look when a scan fails.
- Don't bring back the dashboard, plans or reviews. Leaving them out is the point.
- Old `pact` in `../tools/projects-activity` stays untouched.
- After a change: `cargo test`, then `cargo install --path . --root ~/.local`.
- Staging, commits and pushes need Ryan's explicit word.
