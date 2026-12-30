# peek

Minimal, fast terminal file explorer — navigate directories, view files and diffs inline with live search, and edit directly inside `peek` (or delegate to `$EDITOR` / `microsoft/edit`).

```
 ~/projects                                          main · browse · 1/3
 ───────────────────────────────────────────────────────────────────────
 ▌ ▸ src/
     Cargo.toml                                                182 B
     README.md                                                5.0 KB

 ───────────────────────────────────────────────────────────────────────
 ↑↓ move   enter open   e edit   E ext   g git   f files   / text
```

## Install

Requires [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) and
[fd](https://github.com/sharkdp/fd) (`fd`/`fdfind`) for search.
Navigation and file viewing work without them.

**Linux / macOS (and Git Bash on Windows):**

```bash
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/snvshal/peek/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/snvshal/peek/main/install.ps1 | iex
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

`install.sh` puts `peek` in `~/.local/bin/` (or `/usr/local/bin/` when run as root); `install.ps1` puts `peek.exe` in `%LOCALAPPDATA%\Programs\peek\` and adds it to your user `PATH`; `cargo install` puts it in `~/.cargo/bin/`. Then run:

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

| Key                   | Browse mode                | Viewer / Diff mode           | Quick Edit mode           | Git status mode       |
| --------------------- | -------------------------- | ---------------------------- | ------------------------- | --------------------- |
| `↑`/`↓` `j`/`k`       | Move selection             | Scroll / cycle matches       | Move cursor               | Move selection        |
| `Ctrl+↑`/`↓` `PgUp`/`PgDn` | Jump 10 rows          | Scroll 10 lines              | Jump page / 10 lines      | Jump 10 rows          |
| `Ctrl+←`/`→`          | Fast pan preview (16 cols) | Fast pan (when unwrapped)    | Jump word                 | Fast pan preview (16 cols) |
| `Home` / `End`        | First / last entry (or top / bottom of preview) | Top / bottom of file | Start / end of line | First / last entry (or top / bottom of preview) |
| `Enter` `l`           | Open dir / view file       | —                            | Newline (auto-indent)     | Show diff / combined  |
| `Space` / `→`         | Expand/collapse dir; `→` on file opens/focuses preview (or full View if narrow) | Pan right (when unwrapped) | — | Expand/collapse section; `→` on file opens/focuses diff preview (or full Diff if narrow) |
| `←`                   | Pan left / return to list / close preview / collapse / parent | Pan left (when unwrapped) | Move cursor left | Pan left / return to list / close preview / collapse / header |
| `Esc`                 | Parent dir (remembers child) | Exit viewer / back to git  | Exit (prompts if unsaved) | Exit to browse        |
| `e`                   | Quick edit file (built-in) | Quick edit at current line   | —                         | —                     |
| `E`                   | Edit in `$EDITOR` / `edit` | Edit in `$EDITOR` / `edit`   | —                         | —                     |
| `y`                   | Copy file path (OSC 52)    | Copy file path (OSC 52)      | —                         | Copy file path (OSC 52) |
| `a` (`Ctrl+Enter`)    | Action menu (bottom strip) | —                            | —                         | —                     |
| `n` / `N`             | New file / new folder      | —                            | —                         | —                     |
| `r` / `d`             | Rename / delete (confirm)  | —                            | —                         | —                     |
| `.`                   | Toggle OS-hidden (Win/macOS) | —                          | —                         | —                     |
| `g`                   | Enter git status           | Cycle diffs / show file      | —                         | Exit to browse        |
| `s`                   | —                          | —                            | —                         | Stage / unstage file or group |
| `u`                   | —                          | —                            | —                         | Discard unstaged file (confirm) |
| `c`                   | —                          | —                            | —                         | Commit staged changes (`-m`) |
| `h`                   | —                          | —                            | —                         | View recent commit log       |
| `Ctrl+G` (`:` in View) | —                         | Go to line number            | Go to `[line][:col]`      | —                     |
| `w` (`←`/`→` `h`/`l`) | —                         | Toggle wrap / pan horizontally | —                       | —                     |
| `Ctrl+S`              | —                          | —                            | Save file                 | —                     |
| `Ctrl+C` / `X` / `V`  | `Ctrl+C` quits             | `Ctrl+C` quits               | Copy / Cut / Paste (line if none; OSC 52 + internal) | `Ctrl+C` quits |
| `Ctrl+A` / `Shift+Arrows` | —                      | —                            | Select all / select text  | —                     |
| `Ctrl+Z` / `Ctrl+Y`   | —                          | —                            | Undo / Redo               | —                     |
| `q`                   | Quit                       | — (`Esc` exits)              | (types `q`; `Ctrl+Q` exits w/ prompt) | — (`Esc` exits) |
| `f`                   | File name search (live)    | —                            | —                         | —                     |
| `/` (`Ctrl+F` Edit)   | Text content search (live) | In-file search (live)        | In-editor search (live)   | —                     |
| `Alt+c`               | Toggle case sensitivity    | Toggle case sensitivity      | —                         | —                     |
| `Alt+w`               | Toggle whole word          | Toggle whole word            | —                         | —                     |

## Editing

- **`e` — Built-in Quick Edit**: Opens text files (up to 1 MB) right inside `peek` with line numbers, active-line highlight, horizontal scrolling, auto-indent, `Tab` (4 spaces), smart `Home`, `Ctrl+←`/`→` word jumps, `Shift+Arrows`/`Shift+Home`/`Shift+End`/`Ctrl+A` selection, `Ctrl+C`/`X`/`V` copy/cut/paste (line-wise when nothing is selected; OSC 52 + internal clipboard), undo/redo (`Ctrl+Z`/`Ctrl+Y`), `Ctrl+F` live search (with `Aa`/`Ww`), `Ctrl+G` go-to-line, and `LF`/`CRLF` preservation. Exits with `Esc`/`Ctrl+Q` and an unsaved-changes prompt (`y` Save, `n` Discard, `c`/`Esc` Cancel).
- **`E` — External Editor**: Resolves `$EDITOR` → `$VISUAL` → `edit` → `nano` → `nvim` → `vim` → `vi` (supports quoted paths and arguments like `"C:\Program Files\...\Code.exe" --wait`). Binary, non-UTF-8, or > 1 MB files are refused by `e` with a notice prompting you to press `E`.

## Search

- **File name search** (`f` in browse): live results via `fd`, includes non-ignored dotfiles (excludes `.git/`), respects `.gitignore` and Win/macOS `.` OS-hidden toggle.
- **Repo text search** (`/` in browse): live results via `rg`, includes non-ignored dotfiles (excludes `.git/`), respects `.gitignore` and Win/macOS `.` OS-hidden toggle.
- **In-file search** (`/` in viewer): live substring match, `↑`/`↓` cycle results, highlighted in yellow.
- Press `Enter` on a repo text search result to open the file at the matching line with the query pre-filled.
- While typing a query, press **`Alt+c`** to toggle case sensitivity (`aa`) and **`Alt+w`** to toggle whole-word matching (`ww`). Active toggles shown in the accent color in the search header.

## Viewer

- Inline file viewer with line numbers, dual `old`/`new` diff line numbers, and Unicode-safe wrapping.
- Press `w` to toggle soft-wrap (`nowrap` in the header) and use `←`/`→` (`h`/`l`) to pan horizontally.
- Truncates at 100 KB with a dedicated bottom notice bar. Binary files detected and flagged.
- Continuation lines show blank padding instead of repeating the line number.
- Press `Ctrl+G` (or `:` in viewer) to jump to a specific line number (or `line[:col]` in Quick Edit).
- **Side-by-side preview** (Browse & Git status, terminal width ≥ 100 cols): press `→` on a file to open a read-only preview pane (38/62 split), press `→` again to focus it (filename uses the Git status color, or blue if unchanged; `file`/`diff` stays muted) for `↑`/`↓`/`PgUp`/`PgDn` and `←`/`→` scrolling. `Esc` (or `←` at column 0) returns to the list; `←` on the list closes it. On narrow terminals, `→` opens full View/Diff directly.

## Git Integration

Press `g` in browse mode to open git status. Files are grouped as
**Staged**, **Unstaged**, and **Untracked** changes.

- `↑`/`↓` to move between entries.
- `Enter` on a file to view its diff (staged, unstaged, or untracked).
- `Enter` on a header (e.g. **Staged Changes**) to view a combined diff
  of all files in that category.
- `Space` / `→` to expand or collapse section headers (`Space` on a file folds its section; `←` jumps to header then collapses).
- `s` to stage an unstaged/untracked file or unstage a staged file
  (also works on section headers — even when collapsed).
- `c` to commit staged changes with a single-line message (`git commit -m`).
- `h` to view the last 100 commits in the read-only Viewer (`/` search, `w` wrap, `Esc` back).
- Refreshes automatically every 2 seconds (preserving selection and collapsed sections); press `r` to refresh immediately.
- `g` in viewer mode cycles between the current file, its staged diff,
  unstaged diff, and untracked diff.
- `e` is disabled in git status and combined diff views.
- `Esc` returns from a diff view to the git status list.

The current branch name is shown in the path bar and git headers. In Browse mode, gitignored entries are dimmed (`git check-ignore`), and staged/unstaged/untracked entries (plus parent folders) have their names colored green/amber/lavender (updated in a background thread).

## Development

```bash
# Build (debug)
cargo build --locked

# Build (release)
cargo build --release --locked

# Run clippy lints
cargo clippy --locked --all-targets -- -D warnings

# Format code
cargo fmt

# Run tests
cargo test --locked
```

## Philosophy

Instant startup, under 15 MB idle, no plugins, no indexing, no bloat.
