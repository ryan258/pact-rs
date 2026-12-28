# pact-rs

Says what changed in `~/Projects`, what's next, and what Git is waiting on. It's the used part of [`pact`](../tools/projects-activity/README.md), rebuilt in Rust.

| Run | What you get |
|---|---|
| `pact-rs` | What changed since your last look, then every `NEXT.md` step |
| `pact-rs closer` | Where a project is, its Git state and its full next step |
| `pact-rs git` | Checkouts with something to push, pull or commit |
| `pact-rs page` | The live Git page in your browser (`--no-open` prints the address). Control-C stops it |

Running `pact-rs` on its own saves a new look. The other commands don't.

## Install or update

Needs Rust and Git. From this folder:

```bash
cargo install --path . --root ~/.local
```

## Test

```bash
cargo test
```

The tests use throwaway repositories and never touch your projects.

## If something goes wrong

- **"The last look is unreadable":** move `~/.local/state/pact-rs/last-look` aside and run `pact-rs` again. You lose one comparison and nothing else.
- **"Port 7228 is not available":** another program has it. Run `PACT_RS_PORT=7229 pact-rs page`.
- **Remove it:** `cargo uninstall pact-rs --root ~/.local`, then delete `~/.local/state/pact-rs`.

What it does and doesn't do is in [spec.md](spec.md). Old `pact` still works and shares nothing with this.
