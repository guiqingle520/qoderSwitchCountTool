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

- **Multi-Region Concurrent Queries**: Fetches plan credits, add-on credits, org resource packages, and expiration timestamps concurrently across Global and CN endpoints, caching auto-detected regions. Batch refreshes are capped at 6 in-flight requests to avoid server-side rate limiting.
- **CLI & Interactive TUI**: Renders colorized tables or masked JSON via `qsw ls`, plus a full-screen TUI with real-time Chinese/English switching.
- **Flexible Switching & Isolated Runs**: Supports persistent Windows User environment updates, PowerShell/Bash/CMD shell snippets, and scoped `qsw run` invocations without altering global env.
- **Safe Import & Diagnostics**: Supports masked terminal key entry, multi-format batch imports, and redacted endpoint diagnostics via `qsw status` and `qsw doctor --raw`.
- **Local Key Encryption**: On Windows, PATs in `accounts.json` are transparently encrypted with DPAPI before hitting disk, with smooth migration from legacy plaintext configs; writes are always atomic.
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

On Windows, put `qsw.exe` where you plan to keep it and open the dashboard once. It adds its folder to your user `PATH`, so new terminals can run `qsw` directly. On macOS, put the binary in a directory already on your `PATH`, or run `./qsw` from the extracted folder.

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
| `qsw ls` | `list` | `--json`, `--no-refresh`, `--sort <remaining\|name\|usage\|region>`, `--region <all\|global\|cn>` | List accounts and query credit balances (`--region` filters by region scope) |
| `qsw add [NAME]` | — | `--key <KEY\|->`, `--region <auto\|global\|cn>`, `--base-url`, `--note`, `--no-verify`, `--force` | Add a new account (omit `--key` for masked prompt) |
| `qsw import <FILE>` | — | `--region <auto\|global\|cn>`, `--no-verify`, `--force` | Batch import accounts from text or JSON |
| `qsw edit <NAME>` | — | `--key`, `--region`, `--base-url`, `--clear-base-url`, `--note` | Edit an existing account |
| `qsw rename <OLD> <NEW>` | — | — | Rename an account alias |
| `qsw rm <NAME>` | `remove`, `del` | — | Remove a saved account |
| `qsw use [NAME]` | `switch` | `--best`, `--region <all\|global\|cn>` | Set Windows User `QODER_PERSONAL_ACCESS_TOKEN`; with `--best`, pick within the `--region` scope |
| `qsw auto` | — | `--region <all\|global\|cn>` | Shortcut for `qsw use --best` (`--region` restricts the picking scope) |
| `qsw clear` | `logout` | `--region <all\|global\|cn>` | Clear User PAT (default `all` clears both Global/CN) and revert to `~/.qoder` / `~/.qoder-cn` browser auth |
| `qsw run [NAME]` | — | `--best`, `--browser`, `--user`, `--region <auto\|global\|cn>`, `-d/--dir <DIR>`, `--pick`, `-- <ARGS>...` | Launch `qodercli` or `qoderclicn` with credentials scoped to that launch |
| `qsw env [NAME]` | — | `--clear`, `--region <all\|global\|cn>`, `--shell <powershell\|cmd\|bash>` | Print shell snippet to set/unset the region-matched PAT in current shell |
| `qsw init <SHELL>` | — | `--install`, `--profile-path <PATH>` | Print shell wrapper or install into PowerShell `$PROFILE` |
| `qsw status` | `current` | `--verify-cli`, `--json` | Show active auth source and env sync status |
| `qsw doctor [NAME]` | — | `--raw` | Diagnose `qodercli`, API reachability, and redacted payloads |
| `qsw lang [zh\|en]` | — | — | Show or persist default UI language |
| `qsw update` | `upgrade` | `--check`, `--version <TAG>`, `--force` | Check for updates or self-update from GitHub Releases |

### Region arguments: `Region` vs `RegionScope`

`qsw` separates two region semantics so `--region auto` is no longer overloaded:

- **Account region (`Region`: `auto` / `global` / `cn`)** — used by `qsw add` / `import` / `edit` / `run`; describes which region a single account belongs to. `auto` means probe over the network.
- **Scope filter (`RegionScope`: `all` / `global` / `cn`)** — used by `qsw ls` / `use` / `auto` / `clear` / `env`; describes which regions an operation covers. `all` means no restriction. **`auto` is still accepted as a backward-compatible alias for `all`.**

```powershell
# Show China accounts only
qsw ls --region cn

# Pick the healthy account with the highest remaining credits among Global accounts only
qsw auto --region global
qsw use --best --region cn
```

Download the [UTF-8 import template](https://raw.githubusercontent.com/guiqingle520/qoderSwitchCountTool/main/assets/qsw-import-template.txt), or press `Ctrl+S` in the TUI import dialog to save a copy to the current folder.

`qsw import` supports the following formats (text files ignore `#` and `//` comment lines):

- Key per line: `pt-xxxx`
- Key-value pair: `work=pt-xxxx`
- Comma-separated: `cn-dev, pt-xxxx, cn, team note`
- JSON array: array of raw key strings or objects with `name`, `key`/`token`/`personal_token`, `region`, and `note`

## Shell Integration

### Qoder CLI in Orca on Windows

In Orca, open **Settings → Agents** and expand each agent separately. Enter the absolute path to the updated `qsw.exe` in **Command** and the corresponding argument list in **Arguments**.

| Orca agent | Command (example path) | Arguments |
| --- | --- | --- |
| Qoder CLI | `C:\Tools\qsw\qsw.exe` | `run --user --region global --` |
| Qoder CLI China | `C:\Tools\qsw\qsw.exe` | `run --user --region cn --` |

Qoder CLI receives the arguments after `--`. For example, to enable YOLO mode, append ` --yolo` to the corresponding **Arguments** field.

Launch the agent in **CLI** mode. On every launch, `qsw` reads the selected region's current PAT from the Windows User environment. After switching accounts in the TUI or with `qsw use`, start a new session to use the updated PAT. If the region has no PAT set, Qoder CLI uses its local browser login. The Orca configuration only needs the launch command.

### Windows PowerShell

Install the auto-sync block into `$PROFILE` (covering both Windows PowerShell 5.1 and PowerShell 7+ profiles when present, idempotent). Every new PowerShell terminal automatically syncs both PAT variables from Windows User Registry on startup (without restarting Orca / IDEs), and `$env:QODER_PERSONAL_ACCESS_TOKEN` (Global `qodercli`) and `$env:QODERCN_PERSONAL_ACCESS_TOKEN` (China `qoderclicn`) also update immediately after `qsw use` / `qsw auto` / `qsw clear` or switching inside the TUI:

```powershell
qsw init powershell --install
. $PROFILE
```

Without modifying `$PROFILE`, you can apply a switch in the current session manually:

```powershell
qsw env work --shell powershell | Invoke-Expression
```

### Windows CMD

`qsw use` changes the Windows User PAT. An open CMD window can still have the previous process PAT. Run `qsw run --user --region global` to launch Qoder with the User setting immediately. Use `cn` for the China edition.

To run `qodercli` directly from the current CMD window, sync the corresponding region first:

```bat
for /f "delims=" %i in ('qsw env --region global --shell cmd') do @%i
qsw status
```

### Windows Git Bash (Orca / IDE Bash Terminals)

If you launch `qodercli` / `qoderclicn` inside Git Bash or Orca's embedded Bash terminals, install the auto-sync block into `~/.bash_profile` (and `~/.bashrc` if present) so every new Git Bash window automatically syncs both PAT variables from Windows User Registry on startup:

```sh
qsw init bash --install
source ~/.bash_profile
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
| `Tab` / `←` / `→` / `1` / `2` | Switch between **Qoder (Global)** and **Qoder CN (China)** region tabs |
| `↑` / `↓` or `k` / `j` | Move selection up/down in the active tab |
| `Enter` | Switch the active region's User PAT to selected account |
| `x` | Open working directory picker (path input, recent history, directory browser, and `Ctrl+O` native folder dialog) and launch `qodercli` or `qoderclicn` for the account |
| `Ctrl+V` / mouse paste | Paste into the Add Account and Working Directory modal inputs. In the directory modal, pasting **replaces** the whole input (no need to press `Ctrl+U` first), strips newlines and surrounding quotes (compatible with Windows Explorer "Copy as path"), and refreshes the directory browser below when the result is a valid directory. In the add-account modal, newlines are filtered and leading/trailing whitespace is trimmed |
| `b` | Switch to healthy account with highest remaining credits in the active tab |
| `r` | Refresh all accounts concurrently |
| `a` | Add account (defaults to active tab's region; `Tab` next field, `←`/`→`/`Space` cycle region, `Ctrl+R` toggle key visibility, `Enter` save) |
| `i` | Batch import accounts from a UTF-8 text, CSV, or JSON file. Press `Ctrl+O` to choose a file on Windows or macOS, or type or paste the path with `Ctrl+V`. Press `Enter` to verify and import. Entries without a region use the active tab. Duplicate entries are skipped |
| `d` / `Delete` | Remove selected account (with confirmation and active-account env warning) |
| `s` | Cycle sort order (Remaining / Name / Usage % / Region) |
| `c` | Clear User PAT for the active tab (`QODER_PERSONAL_ACCESS_TOKEN` or `QODERCN_PERSONAL_ACCESS_TOKEN`) |
| `u` | Check for updates or reopen the update confirmation |
| `p` | Open network proxy settings |
| `l` | Toggle Simplified Chinese / English UI and save |
| `?` | Open full keyboard shortcuts and status legend overlay |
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

When the TUI finds an update, it shows the current and available versions. Press `y` to install, or `n` / `Esc` to defer. Press `u` to reopen the confirmation.

## Configuration & Environment Variables

Local state is stored under `qoder-switch/` in the OS config directory (overridable via `QSW_CONFIG_DIR`):

- `accounts.json`: Saved accounts, cached quota/profile data, and settings (`0600` permissions on Unix).
- `update-check.json`: Cached latest GitHub release check metadata.

### Network proxy

Run `qsw` and press `p`. Use `←` / `→` to change the mode, `Enter` to save, or `Esc` to cancel.

- **Use environment (default)** reads `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY`.
- **Manual** uses a proxy URL with an explicit port, such as `http://127.0.0.1:7890`. HTTP, HTTPS, SOCKS5, and SOCKS5H are supported. Use `Tab` to move between fields and `F2` to show or hide the URL. For authentication, include `username:password@` in the URL and percent-encode special characters in the credentials.
- **Direct** ignores proxy environment variables.

Separate manual bypass rules with commas or newlines. `example.com` matches the domain and its subdomains, `127.0.0.1` matches that IP exactly, `*.example.com` matches subdomains, and `*` bypasses the proxy for all destinations.

Settings are saved to `accounts.json` and used for qsw's OpenAPI and GitHub update requests. Launched `qodercli` / `qoderclicn` processes use their own proxy configuration. On Windows, the saved proxy URL is encrypted with DPAPI.

### Local key encryption (Windows DPAPI)

On Windows, PAT keys persisted into `accounts.json` are transparently encrypted with system DPAPI (`CryptProtectData` / `CryptUnprotectData`) and stored as `dpapi:v1:<base64>`:

- **Transparent**: encryption/decryption only happens when reading or writing the config file; in-memory keys and all CLI / TUI output stay plaintext, with no extra unlock step.
- **Bound to the current user**: DPAPI ciphertext can only be decrypted by the same Windows user on the same machine, so copying `accounts.json` to another account does not expose the keys.
- **Smooth migration**: legacy plaintext `accounts.json` files load as-is and are upgraded to the encrypted format on the next save.
- **Non-Windows platforms** perform no DPAPI encryption and continue to rely on `0600` file permissions to protect plaintext keys.

Writes use a "unique temp file (name embeds PID + nanosecond timestamp + monotonic counter) + atomic replace" strategy: Windows uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` while other platforms use `fs::rename`, so an interrupted or concurrent multi-process write never corrupts the existing config file.

| Variable | Description |
| --- | --- |
| `QODER_PERSONAL_ACCESS_TOKEN` | PAT read by Global Qoder CLI (`qodercli`; process env takes precedence over User env) |
| `QODERCN_PERSONAL_ACCESS_TOKEN` | PAT read by China Qoder CLI (`qoderclicn`; process env takes precedence over User env) |
| `QSW_CONFIG_DIR` | Override directory for `accounts.json` and `update-check.json` |
| `QSW_LANG` | Override UI language (`zh` / `en`) |
| `QSW_NO_UPDATE_CHECK` | Set to `1` / `true` / `yes` to disable automatic background update checks |
| `GITHUB_TOKEN` / `GH_TOKEN` | Optional token for higher GitHub Releases API rate limits |
