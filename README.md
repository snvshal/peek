# peek

Minimal, fast terminal file explorer — navigate directories and view files inline with live search (file name and text content). Delegates editing to `$EDITOR`.

```
┌──────────────────────────────────────┐
│ ~/projects  [main]                   │
├──────────────────────────────────────┤
│ > src/                               │
│   Cargo.toml                         │
│   README.md                          │
├──────────────────────────────────────┤
│ ↑↓ Move  Enter Open  Esc Parent      │
│ e Edit  g Git  f Find  / Find  q Quit│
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

| Key             | Browse mode                | Viewer mode                  | Git status mode       |
| --------------- | -------------------------- | ---------------------------- | --------------------- |
| `↑`/`↓` `j`/`k` | Move selection             | Scroll / cycle matches       | Move selection        |
| `Enter` `l`     | Open dir / view file       | —                            | Show diff / combined  |
| `Esc`           | Parent dir (not at root)   | Exit viewer / back to git    | Exit to browse        |
| `e`             | Edit file in `$EDITOR`     | Edit viewed file             | —                     |
| `g`             | Enter git status           | Cycle diffs / show file      | Exit to browse        |
| `q`             | Quit                       | Exit viewer                  | Quit                  |
| `f`             | File name search (live)    | —                            | —                     |
| `/`             | Text content search (live) | In-file search (live)        | —                     |
| `Alt+c`         | Toggle case sensitivity    | Toggle case sensitivity      | —                     |
| `Alt+w`         | Toggle whole word          | Toggle whole word            | —                     |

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

## Git Integration

Press `g` in browse mode to open git status. Files are grouped as
**Staged**, **Unstaged**, and **Untracked** changes.

- `↑`/`↓` to move between entries.
- `Enter` on a file to view its diff (staged, unstaged, or untracked).
- `Enter` on a header (e.g. **Staged Changes**) to view a combined diff
  of all files in that category.
- `g` in viewer mode cycles between the current file, its staged diff,
  unstaged diff, and untracked diff.
- `e` is disabled in git status and combined diff views.
- `Esc` returns from a diff view to the git status list.

The current branch name is shown in the path bar and git headers.

## Development

```bash
# Build (debug)
cargo build

# Build (release)
cargo build --release

# Run clippy lints
cargo clippy -- -D warnings

# Format code
cargo fmt

# Run tests
cargo test
```

## Philosophy

Instant startup, under 15 MB idle, no plugins, no indexing, no bloat.
