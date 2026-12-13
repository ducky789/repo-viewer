# repo-viewer

Read-only web viewer for the Git repository of the current directory: browse
files, history and diffs in the browser.
Server-rendered HTML; a small optional script adds copy buttons, relative
times and live reload (open pages reload when the repository changes).
Languages (the language bar and syntax highlighting) are detected by GitHub
Linguist itself, so `ruby` with the `github-linguist` gem should be on `PATH`
(the Nix package brings it); without it, a simpler fallback is used.

```sh
cd ~/src/my-project          # any directory inside a repository (work tree or bare)
repo-viewer                  # listens on 0.0.0.0:3000, prints the URL and a QR code
repo-viewer --listen 127.0.0.1:8080 --name my-project
```

There is no configuration file. Options (`repo-viewer --help`):

| Option | Default |
|---|---|
| `--listen <ADDR>` | `0.0.0.0:3000` (reachable from other devices on the network) |
| `--base-url <URL>` | `http://<LAN address>:<port>`; set it to the public URL behind a proxy |
| `--name <NAME>` | `repo-viewer` |
| `--timezone <TZ>` | `Asia/Tokyo` |
| `--cache-dir <DIR>` | `$XDG_CACHE_HOME/repo-viewer` or `~/.cache/repo-viewer` |

On a terminal, the URL is also printed as a QR code to open it on a phone.
Only committed content is shown, and every local branch and tag is published
to anyone who can reach the address.

- Specification: [`SPEC.md`](SPEC.md)
- NixOS: `flake.nix` provides the package, a module (`services.repo-viewer`) and a dev shell (SPEC §16)

## Build and test

```sh
nix build              # or: nix develop, then cargo as below
cargo build --release
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

The tests need `git` (2.34 or later) and a `ruby` that can `require 'linguist'`
(the `github-linguist` gem) on `PATH`; `nix develop` provides both.

- **HTML snapshots** live in `tests/snapshots/` ([insta](https://insta.rs)). After an
  intended change to the pages, review them with `cargo insta review`, or accept
  all with `INSTA_UPDATE=always cargo test --test web_pages`.
