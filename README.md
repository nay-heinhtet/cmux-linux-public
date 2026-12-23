# cmux-linux

An unofficial Linux port of [cmux](https://github.com/manaflow-ai/cmux): workspaces of terminals, a browser and coding agents, with vertical tabs. It is a GTK 4 and libadwaita app that runs on top of cmux's own `cmux-tui` server.

**This is not an official cmux app.** Manaflow, the company behind cmux, does not make, support or endorse it. Please report problems with this app [here](https://github.com/nay-heinhtet/cmux-linux-public/issues), not to Manaflow.

It is built for the author's own Arch Linux laptop and shared as it is, with no promise of support.

## What works

[PARITY.md](PARITY.md) lists every feature of the Mac app, and whether it works, works differently or is missing here. Features that need a paid cmux account, and Mac-only features, are not included.

## Build

You need Rust, GTK 4, libadwaita, VTE 4, and a checkout of cmux beside this folder at the commit named in `Cargo.toml`, with its `cmux-tui` server built.

```sh
cargo build --release
target/release/cmux-linux
```

`packaging/arch/PKGBUILD` builds an Arch package from this folder.

The browser pane runs web pages in Chromium's sandbox, which needs unprivileged user namespaces. Arch's standard kernel allows them. Where they are turned off, the browser pane stays off and the rest of the app works.

## Licence

GPL-3.0-or-later; see [LICENSE](LICENSE). [NOTICE](NOTICE) says what comes from cmux and what was changed, and lists the third-party parts.
