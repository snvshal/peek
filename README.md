# peek

Minimal, fast terminal file explorer — navigate directories and view files inline with live search (file name and text content). Delegates editing to `$EDITOR`.

```
┌──────────────────────────────────────┐
│ ~/projects                           │
├──────────────────────────────────────┤
│ > src/                               │
│   Cargo.toml                         │
│   README.md                          │
├──────────────────────────────────────┤
│ ↑↓ Move  Enter Open  b Parent  e Edit│
│ f Find File  / Find Text  q Quit     │
└──────────────────────────────────────┘
```

## Install

Requires [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) and
[fd](https://github.com/sharkdp/fd) (`fd`/`fdfind`) for search.
Navigation and file viewing work without them.

```bash
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/snvshal/peek/main/install.sh | sh
```

Or via cargo:

```bash
cargo install --git https://github.com/snvshal/peek.git
```

Or from source:

```bash
git clone https://github.com/snvshal/peek.git
cd peek
cargo install --path .
```

Both install `peek` to `~/.cargo/bin/`. Then run:

```
peek                    # current directory
peek ~/projects         # specific directory
```

### Build without installing

```bash
git clone https://github.com/snvshal/peek.git
cd peek
cargo build --release
./target/release/peek [directory]
```

## Usage

```
peek                    # current directory
peek ~/projects         # specific directory
peek --help             # show help
peek --version          # show version
```

## Keys

| Key             | Browse mode                | Viewer mode             |
| --------------- | -------------------------- | ----------------------- |
| `↑`/`↓` `j`/`k` | Move selection             | Scroll / cycle matches  |
| `Enter` `l`     | Open dir / view file       | —                       |
| `b`             | Parent dir (not at root)   | —                       |
| `e`             | Edit file in `$EDITOR`     | Edit viewed file        |
| `q`             | Quit                       | Exit viewer             |
| `Esc`           | Cancel search              | Exit viewer             |
| `f`             | File name search (live)    | —                       |
| `/`             | Text content search (live) | In-file search (live)   |
| `Alt+c`         | Toggle case sensitivity    | Toggle case sensitivity |
| `Alt+w`         | Toggle whole word          | Toggle whole word       |

## Search

- **File name search** (`f` in browse): live results via `fd`, respects `.gitignore`.
- **Repo text search** (`/` in browse): live results via `rg`, respects `.gitignore`.
- **In-file search** (`/` in viewer): live substring match, `↑`/`↓` cycle results, highlighted in yellow.
- Press `Enter` on a repo text search result to open the file at the matching line with the query pre-filled.
- While typing a query, press **`Alt+c`** to toggle case sensitivity (`[Aa]`) and **`Alt+w`** to toggle whole-word matching (`[Ww]`). Active toggles shown in yellow in the search header.

## Viewer

- Inline file viewer with line numbers and long-line wrapping.
- Truncates at 100 KB. Binary files detected and flagged.
- Continuation lines show blank padding instead of repeating the line number.

## Philosophy

Instant startup, under 15 MB idle, no plugins, no indexing, no bloat.
