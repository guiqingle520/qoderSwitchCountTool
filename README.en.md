<div align="center">
  <p>
    <img src="assets/logo.svg" alt="qsw logo" width="84" height="84" />
  </p>
  <h1>qsw (qoder-switch)</h1>
  <p>
    <strong>Multi-account Personal Access Token (PAT) credit viewer and switcher for Qoder CLI</strong><br />
    Single standalone binary with zero runtime dependencies, supporting Global (<code>openapi.qoder.sh</code>), China (<code>openapi.qoder.com.cn</code>), and <code>auto</code> region detection — complete with concurrent CLI tables, an interactive TUI dashboard, bilingual UI (EN/中文), and one-command <code>qsw update</code>.
  </p>
  <p>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/releases"><img src="https://img.shields.io/github/v/release/guiqingle520/qoderSwitchCountTool?label=release&color=6366f1" alt="Release" /></a>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-windows.yml"><img src="https://img.shields.io/github/actions/workflow/status/guiqingle520/qoderSwitchCountTool/package-windows.yml?branch=main&logo=github&label=Windows" alt="Windows CI" /></a>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-macos.yml"><img src="https://img.shields.io/github/actions/workflow/status/guiqingle520/qoderSwitchCountTool/package-macos.yml?branch=main&logo=github&label=macOS" alt="macOS CI" /></a>
    <img src="https://img.shields.io/badge/Rust-2021-orange?logo=rust&logoColor=white" alt="Rust 2021" />
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-0ea5e9" alt="Platform" />
    <img src="https://img.shields.io/badge/commands-17-10b981" alt="17 Commands" />
    <a href="README.md"><img src="https://img.shields.io/badge/lang-%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-f59e0b" alt="简体中文 README" /></a>
  </p>
  <p>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/releases/latest"><strong>▶ Download Latest Release</strong></a>
    · <a href="README.md">简体中文</a> | <strong>English</strong>
    · <a href="#quick-start">Quick Start</a>
    · <a href="#commands">Commands</a>
    · <a href="#tui-keybindings">TUI Keybindings</a>
  </p>
</div>

## Features

- **Multi-Region Concurrent Queries**: Fetches plan credits, add-on credits, org resource packages, and expiration timestamps concurrently across Global and CN endpoints, caching auto-detected regions.
- **CLI & Interactive TUI**: Renders colorized tables or masked JSON via `qsw ls`, plus a full-screen TUI with real-time Chinese/English switching.
- **Flexible Switching & Isolated Runs**: Supports persistent Windows User environment updates, PowerShell/Bash/CMD shell snippets, and scoped `qsw run` invocations without altering global env.
- **Safe Import & Diagnostics**: Supports masked terminal key entry, multi-format batch imports, and redacted endpoint diagnostics via `qsw status` and `qsw doctor --raw`.
- **Online Update Check & Self-Update**: Checks GitHub Releases and performs SHA256-verified in-place binary upgrades.

## Installation

### Download from GitHub Releases

Download the prebuilt archive for your platform from the [Releases page](https://github.com/guiqingle520/qoderSwitchCountTool/releases) (each archive contains only the binary and `README.md`):

| Platform / Arch | Archive |
| --- | --- |
| Windows x64 | `qsw-windows-x64.zip` |
| macOS Intel (`x86_64`) | `qsw-macos-x64.tar.gz` |
| macOS Apple Silicon (`arm64`) | `qsw-macos-arm64.tar.gz` |
| Checksums | `SHA256SUMS.txt` |

Extract the binary into a directory on your `PATH`, or run `./qsw.exe` (Windows) / `./qsw` (macOS) directly.

### Build from Source

Requires the Rust toolchain (`edition = 2021`):

```sh
# Install into Cargo bin directory
cargo install --path .

# Or build the release binary only (output in target/release/)
cargo build --release --locked
```

## Quick Start

```powershell
# 1. Add accounts (masked prompt recommended to keep secrets out of shell history)
qsw add work
qsw add cn1 --key pt-xxxx --region cn --note "CN account"
"pt-xxxx" | qsw add intl1 --key - --region global

# 2. Check credits or launch the interactive TUI dashboard
qsw ls
qsw

# 3. Switch accounts or launch qodercli for a single run
qsw use work
qsw auto
qsw run work
qsw run --best -- -p "hello"
```

## Commands

Global option: `--lang <zh|en>` (overrides UI language for the current invocation).

| Command | Alias | Common Options | Description |
| --- | --- | --- | --- |
| `qsw` / `qsw tui` | — | — | Launch the interactive TUI dashboard (default) |
| `qsw ls` | `list` | `--json`, `--no-refresh`, `--sort <remaining\|name\|usage\|region>` | List accounts and query credit balances |
| `qsw add [NAME]` | — | `--key <KEY\|->`, `--region <auto\|global\|cn>`, `--base-url`, `--note`, `--no-verify`, `--force` | Add a new account (omit `--key` for masked prompt) |
| `qsw import <FILE>` | — | `--region <auto\|global\|cn>`, `--no-verify`, `--force` | Batch import accounts from text or JSON |
| `qsw edit <NAME>` | — | `--key`, `--region`, `--base-url`, `--clear-base-url`, `--note` | Edit an existing account |
| `qsw rename <OLD> <NEW>` | — | — | Rename an account alias |
| `qsw rm <NAME>` | `remove`, `del` | — | Remove a saved account |
| `qsw use [NAME]` | `switch` | `--best` | Set Windows User `QODER_PERSONAL_ACCESS_TOKEN` |
| `qsw auto` | — | — | Shortcut for `qsw use --best` |
| `qsw clear` | `logout` | — | Clear User PAT and revert to `~/.qoder` browser auth |
| `qsw run [NAME]` | — | `--best`, `--browser`, `-d/--dir <DIR>`, `--pick`, `-- <ARGS>...` | Run `qodercli` once in the chosen directory without altering global env |
| `qsw env [NAME]` | — | `--clear`, `--shell <powershell\|cmd\|bash>` | Print shell snippet to set/unset PAT in current shell |
| `qsw init <SHELL>` | — | `--install`, `--profile-path <PATH>` | Print shell wrapper or install into PowerShell `$PROFILE` |
| `qsw status` | `current` | `--verify-cli`, `--json` | Show active auth source and env sync status |
| `qsw doctor [NAME]` | — | `--raw` | Diagnose `qodercli`, API reachability, and redacted payloads |
| `qsw lang [zh\|en]` | — | — | Show or persist default UI language |
| `qsw update` | `upgrade` | `--check`, `--version <TAG>`, `--force` | Check for updates or self-update from GitHub Releases |

`qsw import` supports the following formats (text files ignore `#` and `//` comment lines):

- Key per line: `pt-xxxx`
- Key-value pair: `work=pt-xxxx`
- Comma-separated: `cn-dev, pt-xxxx, cn, team note`
- JSON array: array of raw key strings or objects with `name`, `key`/`token`/`personal_token`, `region`, and `note`

## Shell Integration

### Windows PowerShell

Install the auto-sync wrapper block into `$PROFILE` (idempotent) so `$env:QODER_PERSONAL_ACCESS_TOKEN` updates immediately in the current shell after `qsw use` / `qsw auto` / `qsw clear` or switching inside the TUI:

```powershell
qsw init powershell --install
. $PROFILE
```

Without modifying `$PROFILE`, you can apply a switch in the current session manually:

```powershell
qsw env work --shell powershell | Invoke-Expression
```

### Windows CMD

```bat
for /f "delims=" %i in ('qsw env work --shell cmd') do %i
```

### macOS (zsh / Bash)

```sh
# Switch account in current shell
eval "$(qsw env work --shell bash)"

# Clear PAT and revert to local browser login
eval "$(qsw env --clear --shell bash)"
```

## TUI Keybindings

| Key | Action |
| --- | --- |
| `↑` / `↓` or `k` / `j` | Move selection up/down |
| `Enter` | Switch global User PAT to selected account |
| `x` | Open working directory picker (path input, recent history, directory browser, and `Ctrl+O` native folder dialog) and launch `qodercli` |
| `b` | Switch to healthy account with highest remaining credits |
| `r` | Refresh all accounts concurrently |
| `a` | Add account (`Tab` next field, `←`/`→`/`Space` cycle region, `Enter` save) |
| `d` / `Delete` | Remove selected account (with confirmation) |
| `s` | Cycle sort order (Remaining / Name / Usage % / Region) |
| `c` | Clear global User PAT |
| `u` | Check for updates or self-update immediately |
| `l` | Toggle Simplified Chinese / English UI and save |
| `q` / `Esc` / `Ctrl+C` | Quit TUI |

## Self-Update

```powershell
# Check for newer releases without installing
qsw update --check

# Download, verify SHA256, and replace the running binary in-place
qsw update

# Install a specific release tag (pass --force to reinstall the same version)
qsw update --version v0.2.0 --force
```

`qsw ls` (non-`--json` mode) and the TUI perform background update checks automatically (throttled to every 12 hours, degrading silently if offline).

## Configuration & Environment Variables

Local state is stored under `qoder-switch/` in the OS config directory (overridable via `QSW_CONFIG_DIR`):

- `accounts.json`: Saved accounts, cached quota/profile data, and settings (`0600` permissions on Unix).
- `update-check.json`: Cached latest GitHub release check metadata.

| Variable | Description |
| --- | --- |
| `QODER_PERSONAL_ACCESS_TOKEN` | PAT read by Qoder CLI (process env takes precedence over User env) |
| `QSW_CONFIG_DIR` | Override directory for `accounts.json` and `update-check.json` |
| `QSW_LANG` | Override UI language (`zh` / `en`) |
| `QSW_NO_UPDATE_CHECK` | Set to `1` / `true` / `yes` to disable automatic background update checks |
| `GITHUB_TOKEN` / `GH_TOKEN` | Optional token for higher GitHub Releases API rate limits |
