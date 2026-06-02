# peek

Minimal, fast terminal file explorer — navigate directories and view files inline. Delegates editing to `$EDITOR`.

```
┌────────────────────────────────────┐
│ ~/projects                         │
├────────────────────────────────────┤
│ > src/                             │
│   Cargo.toml                       │
│   README.md                        │
├────────────────────────────────────┤
│ ↑↓ Move  Enter Open  e Edit  q Quit│
└────────────────────────────────────┘
```

## Install

```bash
cargo install peek
```

Or from source:

```bash
git clone <url> && cd peek
cargo build --release
./target/release/peek
```

## Keys

| Key             | Browse mode            | Viewer mode      |
| --------------- | ---------------------- | ---------------- |
| `↑`/`↓` `j`/`k` | Move selection         | Scroll content   |
| `Enter` `l`     | Open dir / view file   | —                |
| `Backspace` `h` | Parent dir             | —                |
| `e`             | Edit file in `$EDITOR` | Edit viewed file |
| `q`             | Quit                   | Go back          |
| `Esc`           | —                      | Go back          |

Enter on a file shows its content inline (up to 100 KB, binary-safe).

## Philosophy

Instant startup, under 15 MB idle, no plugins, no indexing, no bloat.
