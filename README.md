# upnote-cli

Query your local [UpNote](https://getupnote.com) database from the terminal and render notes as formatted markdown — including inline images — without leaving the terminal or having to open the UpNote app.

`upnote-cli` reads the SQLite database and image cache that the UpNote desktop application maintains on your machine, then renders everything with [glamour](https://crates.io/crates/charmed-glamour) (a Rust port of the markdown renderer used in [glow](https://github.com/charmbracelet/glow)).

## How it works

- **Data sources (read-only):** `~/.config/UpNote/upnote.sqlite3`, the image cache at `~/.config/UpNote/images/`, and `~/.config/UpNote/UpNote\ Backup/*/files` (if UpNote attachment backups are enabled).
- **Rendering:** notes are rendered to your terminal. Lists, tables, and code blocks are all formatted; code blocks get syntax highlighting.
- **Images:** supported terminals (kitty and compatible) get inline images via the [kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/). See [Images](#images) for details.

Reading is read-only; the `create`, `add` and `rename` commands also write notebooks, notes, attachments and renames into your UpNote data.

## Prerequisites

- The [Rust toolchain](https://rustup.rs) (`cargo`).
- The [UpNote desktop app](https://upnote.com) installed and signed in (so the local database and image cache exist).
- To see inline images, a terminal that speaks the kitty graphics protocol — [**kitty**](https://github.com/kovidgoyal/kitty), [**WezTerm**](https://github.com/wezterm/wezterm), or [**Ghostty**](https://github.com/ghostty-org/ghostty). In terminals that do not support the image protocol, images are shown as text placeholders (the rest of the note still renders normally).

## Building

```sh
cargo build --release
# binary at: target/release/upnote-cli
```

## Usage

```
upnote-cli [OPTIONS] <COMMAND>
```

### Commands

| Command | Description |
|---|---|
| `search <query...>` | Search notes by title, summary, text, or content. The search is case sensitive. One match displays the note; several matches displays a numbered, alphabetical list you can pick from. |
| `note <id-or-title>` | Show a single note by id or (partial) title. |
| `notebooks` | Print the full notebook tree with per-notebook note counts. |
| `notebook <name-or-id> [--recursive]` | List notes in a notebook (add `--recursive` to include sub-notebooks). |
| `tags` | List all tags with note counts. |
| `tag <name>` | List notes in a tag (leading `#` optional). |
| `list [MODE]` | List notes by category: `all` (default), `trash`, `pinned`, `bookmarked`, `templates`. |
| `stats` | Database statistics (counts, cached image count, DB size). |
| `create notebook <title> [in <parent>]` | Create a notebook (writes). Fails if a notebook with that name already exists. |
| `create note <title> in <notebook>` | Create a note (writes). Reads Markdown body from stdin until EOF. |
| `add <attachment> to <note>` | Append an attachment to a note (writes). `.md` files are appended as Markdown; other files are copied into the image cache and linked as attachments. |
| `rename notebook <current> to <new title>` | Rename a notebook (writes). Fails if the new name collides with another notebook. |
| `rename note <current> to <new title>` | Rename a note (writes). Keeps the note's leading heading and first line in sync. |

### Global options

| Option | Description |
|---|---|
| `--db <PATH>` | Path to `upnote.sqlite3` (default `~/.config/UpNote/upnote.sqlite3`). |
| `--theme <THEME>` | `dark` (default), `light`, `pink`, `dracula`, `tokyo-night`, `ascii`. |
| `--plain` | Plain output: no color, no inline images. |
| `--no-images` | Disable inline images. |
| `--width <COLS>` | Terminal width for wrapping (default: detected). |
| `--limit <N>` | Max notes shown in listings (default `50`). |

### Examples

```sh
upnote-cli search "Welcome to UpNote!"
upnote-cli note "Omarchy Linux"
upnote-cli notebook "Corvette Builds" --recursive
upnote-cli tag "#mechanics"
upnote-cli list pinned
upnote-cli --theme pink --width 100 note "My Note"
upnote-cli --plain stats # for piping / non-tty use

# writing (restart UpNote afterwards if the changes don't appear in the GUI)
upnote-cli create notebook "Corvette Builds 2" in "Corvette Builds"
cat body.md | upnote-cli create note "Winter tire change" in "Corvette Builds"
upnote-cli add receipt.pdf to "Winter tire change"
upnote-cli rename notebook "Corvette Builds 2" to "Corvette Projects"
upnote-cli rename note "Winter tire change" to "Winter tires (done)"
```

## MCP server

`upnote-cli` can also run as a [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server over HTTP, so MCP clients (coding agents, chat apps, etc.) can read and write your UpNote data:

```sh
upnote-cli --mcp-server            # listens on http://127.0.0.1:8100/mcp
upnote-cli --mcp-server=9000       # custom port
```

The server stays in the foreground, keeps printing status lines to the terminal (every request and tool call), and serves JSON-RPC 2.0 over HTTP POST (streamable-HTTP transport with plain `application/json` responses; no SSE stream, no sessions).

It exposes one tool per CLI capability:

| Tool | Purpose |
|---|---|
| `search_notes` | Search by title/summary/text/content |
| `get_note` | Full note by id or partial title |
| `list_notebooks` | Notebook tree with counts |
| `list_notes` | Notes in a notebook (`recursive` optional) |
| `list_tags` / `tag_notes` | Tags and their notes |
| `list_all` | Notes by category (all/trash/pinned/bookmarked/templates) |
| `stats` | Database statistics |
| `create_notebook` | Create a notebook (`parent` optional) |
| `create_note` | Create a note with a markdown body in a notebook |
| `add_attachment` | Append a file to a note (`.md` as markdown, others as attachment) |
| `rename_notebook` | Rename a notebook (`notebook`, `new_title`) |
| `rename_note` | Rename a note (`note`, `new_title`) |

Reads and writes hit the same local database as the CLI. As with the CLI's write commands, an already-running UpNote app only picks the changes up after it restarts.

## Images

When run in a compatible terminal, cached images are embedded inline.

- **Cached images** (already in `~/.config/UpNote/images/`) render immediately.
- **Uncached images** are shown as a placeholder, e.g. `[image not cached] photo.png — open this note in the UpNote app to download it`. The UpNote app downloads images from its own servers when you view a note, so opening the note once in the app makes its images appear here afterwards.
- **Attachments backup fallback:** if you have enabled *Backup attachments* in the UpNote preferences (`SHOULD_BACKUP_ATTACHMENTS` in `~/.config/UpNote/renderer.json`), `upnote-cli` will then also look in the newest `~/.config/UpNote/UpNote Backup/*/files` directory.

In terminals that don't support the kitty protocol, or with `--plain` / `--no-images`, images appear as dim text placeholders instead.

## Notes

- This is a personal productivity tool that operates on your local, already-downloaded data. It sends nothing anywhere and makes no network requests.
- Read commands open the database read-only. `create`, `add` and `rename` open it read-write and mark rows `synced = 0` (new rows get UUIDv7 ids, like the current app) and bump their revision, so UpNote picks the changes up and syncs them on restart. An already-running UpNote does not notice new rows — if a created notebook or note doesn't appear in the GUI, restart the app and it will sync them on startup.
- Although extensive testing has been done, use at your own risk. The author of this program is not liable in any way for any damage done to your data.

## License

[MIT](LICENSE)
