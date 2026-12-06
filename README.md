<div align="center">
  <p>
    <img src="assets/logo.svg" alt="qsw logo" width="84" height="84" />
  </p>
  <h1>qsw (qoder-switch)</h1>
  <p>
    <strong>Qoder CLI 多账号 PAT 积分查看与切换工具</strong><br />
    单文件零运行时依赖，支持国际版（<code>openapi.qoder.sh</code>）、国内版（<code>openapi.qoder.com.cn</code>）与 <code>auto</code> 自动识别 —— 集成实时并发 CLI 表格、交互式 TUI 面板、中英文双语界面（中文/EN）及 <code>qsw update</code> 一键在线更新。
  </p>
  <p>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/releases"><img src="https://img.shields.io/github/v/release/guiqingle520/qoderSwitchCountTool?label=release&color=6366f1" alt="Release" /></a>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-windows.yml"><img src="https://img.shields.io/github/actions/workflow/status/guiqingle520/qoderSwitchCountTool/package-windows.yml?branch=main&logo=github&label=Windows" alt="Windows CI" /></a>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-macos.yml"><img src="https://img.shields.io/github/actions/workflow/status/guiqingle520/qoderSwitchCountTool/package-macos.yml?branch=main&logo=github&label=macOS" alt="macOS CI" /></a>
    <img src="https://img.shields.io/badge/Rust-2021-orange?logo=rust&logoColor=white" alt="Rust 2021" />
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-0ea5e9" alt="Platform" />
    <img src="https://img.shields.io/badge/commands-17-10b981" alt="17 Commands" />
    <a href="README.en.md"><img src="https://img.shields.io/badge/lang-English-f59e0b" alt="English README" /></a>
  </p>
  <p>
    <a href="https://github.com/guiqingle520/qoderSwitchCountTool/releases/latest"><strong>▶ 下载最新版本</strong></a>
    · <strong>简体中文</strong> | <a href="README.en.md">English</a>
    · <a href="#快速开始">快速开始</a>
    · <a href="#命令参考">命令参考</a>
    · <a href="#tui-快捷键">TUI 快捷键</a>
  </p>
</div>

## 功能特性

- **多区域并发查询**：实时并发查询所有账号的套餐额度、加油包、组织资源包与到期时间，`auto` 区域自动探测并缓存所属区。
- **CLI 与交互式 TUI**：提供 `qsw ls` 彩色表格 / JSON 输出以及全屏 TUI 面板，支持中英文界面一键实时切换。
- **灵活切换与隔离启动**：支持修改 Windows User 级环境变量、生成 PowerShell / Bash / CMD 会话片段，以及通过 `qsw run` 临时注入或清除 PAT 启动 `qodercli`。
- **安全导入与诊断**：支持无回显密钥录入与多格式批量导入；内置 `qsw status` 与 `qsw doctor --raw` 脱敏排查端点连通性。
- **在线检测与自更新**：支持从 GitHub Releases 自动检测新版本并经 SHA256 校验后原地替换更新。

## 安装

### 从 GitHub Releases 下载

前往 [Releases 页面](https://github.com/guiqingle520/qoderSwitchCountTool/releases) 下载对应平台压缩包（每个压缩包仅包含可执行文件与 `README.md`）：

| 平台 / 架构 | 下载文件 |
| --- | --- |
| Windows x64 | `qsw-windows-x64.zip` |
| macOS Intel (`x86_64`) | `qsw-macos-x64.tar.gz` |
| macOS Apple Silicon (`arm64`) | `qsw-macos-arm64.tar.gz` |
| 校验文件 | `SHA256SUMS.txt` |

解压后将二进制文件放入 `PATH` 目录即可全局调用，或在解压目录直接运行 `./qsw.exe`（Windows）/ `./qsw`（macOS）。

### 从源码构建

需要 Rust 工具链（`edition = 2021`）：

```sh
# 安装到 Cargo bin 目录
cargo install --path .

# 或仅编译发布版二进制（输出位于 target/release/）
cargo build --release --locked
```

## 快速开始

```powershell
# 1. 添加账号（交互式遮罩输入，避免泄露到命令行历史）
qsw add work
qsw add cn1 --key pt-xxxx --region cn --note "国内账号"
"pt-xxxx" | qsw add intl1 --key - --region global

# 2. 查看积分或打开交互式 TUI 面板
qsw ls
qsw

# 3. 切换账号或单次启动 qodercli
qsw use work
qsw auto
qsw run work
qsw run --best -- -p "hello"
```

## 命令参考

全局选项：`--lang <zh|en>`（临时覆盖输出语言）。

| 命令 | 别名 | 常用参数 | 说明 |
| --- | --- | --- | --- |
| `qsw` / `qsw tui` | — | — | 启动交互式 TUI 面板（默认命令） |
| `qsw ls` | `list` | `--json`、`--no-refresh`、`--sort <remaining\|name\|usage\|region>` | 查询并展示账号积分列表 |
| `qsw add [NAME]` | — | `--key <KEY\|->`、`--region <auto\|global\|cn>`、`--base-url`、`--note`、`--no-verify`、`--force` | 添加新账号（省略 `--key` 进入遮罩输入） |
| `qsw import <FILE>` | — | `--region <auto\|global\|cn>`、`--no-verify`、`--force` | 从文本或 JSON 文件批量导入账号 |
| `qsw edit <NAME>` | — | `--key`、`--region`、`--base-url`、`--clear-base-url`、`--note` | 修改已有账号配置 |
| `qsw rename <OLD> <NEW>` | — | — | 重命名账号别名 |
| `qsw rm <NAME>` | `remove`, `del` | — | 删除已保存账号 |
| `qsw use [NAME]` | `switch` | `--best` | 切换 Windows User 级 PAT 至指定或最多积分账号 |
| `qsw auto` | — | — | `qsw use --best` 的快捷方式 |
| `qsw clear` | `logout` | — | 清除 User 级 PAT，恢复 `~/.qoder` 浏览器登录 |
| `qsw run [NAME]` | — | `--best`、`--browser`、`-d/--dir <DIR>`、`--pick`、`-- <ARGS>...` | 不改全局环境，在指定目录按账号或浏览器模式单次运行 `qodercli` |
| `qsw env [NAME]` | — | `--clear`、`--shell <powershell\|cmd\|bash>` | 输出在当前 Shell 设置或清除 PAT 的语句 |
| `qsw init <SHELL>` | — | `--install`、`--profile-path <PATH>` | 输出 Shell 包装脚本或安装到 PowerShell Profile |
| `qsw status` | `current` | `--verify-cli`、`--json` | 查看当前生效认证源与环境变量同步状态 |
| `qsw doctor [NAME]` | — | `--raw` | 诊断 `qodercli` 路径、OpenAPI 连通性与脱敏接口响应 |
| `qsw lang [zh\|en]` | — | — | 查看或持久化默认界面语言 |
| `qsw update` | `upgrade` | `--check`、`--version <TAG>`、`--force` | 检测 GitHub 新版本或原地在线更新 |

`qsw import` 支持以下格式（文本格式自动忽略 `#`、`//` 注释行）：

- 每行单个密钥：`pt-xxxx`
- 键值对：`work=pt-xxxx`
- 逗号分隔：`cn-dev, pt-xxxx, cn, 备注信息`
- JSON 数组：字符串数组或包含 `name`、`key`/`token`/`personal_token`、`region`、`note` 的对象数组

## Shell 集成

### Windows PowerShell

将自动同步函数写入 `$PROFILE`（幂等更新），此后执行 `qsw use` / `qsw auto` / `qsw clear` 或在 TUI 中切换后，当前终端的 `$env:QODER_PERSONAL_ACCESS_TOKEN` 会立即同步：

```powershell
qsw init powershell --install
. $PROFILE
```

不修改 `$PROFILE` 时，可在当前会话手动生效：

```powershell
qsw env work --shell powershell | Invoke-Expression
```

### Windows CMD

```bat
for /f "delims=" %i in ('qsw env work --shell cmd') do %i
```

### macOS (zsh / Bash)

```sh
# 在当前终端使用指定账号
eval "$(qsw env work --shell bash)"

# 清除当前终端 PAT，恢复浏览器登录
eval "$(qsw env --clear --shell bash)"
```

## TUI 快捷键

| 按键 | 操作 |
| --- | --- |
| `↑` / `↓` 或 `k` / `j` | 上下移动选中的账号 |
| `Enter` | 切换全局 User 级 PAT 至选中账号 |
| `x` | 弹出工作目录选择框（支持输入路径、最近目录、目录浏览与 `Ctrl+O` 系统文件夹选择器），确认后以选中账号启动 `qodercli` |
| `b` | 自动切换至剩余积分最多的健康账号 |
| `r` | 并发刷新所有账号积分 |
| `a` | 新增账号（`Tab` 切字段，`←`/`→`/`空格` 切区域，`Enter` 保存） |
| `d` / `Delete` | 移除选中账号（需二次确认） |
| `s` | 循环切换排序方式（剩余积分 / 别名 / 使用率 / 区域） |
| `c` | 清除全局 User 级 PAT |
| `u` | 检测新版本或直接执行在线更新 |
| `l` | 切换简体中文 / English 界面并保存 |
| `q` / `Esc` / `Ctrl+C` | 退出面板 |

## 在线更新

```powershell
# 仅检查是否有新版本
qsw update --check

# 检测并下载安装最新版本（经 SHA256 校验后原地替换）
qsw update

# 安装指定版本 tag（加 --force 可强制重装同版本）
qsw update --version v0.1.0 --force
```

`qsw ls`（非 `--json` 模式）与 TUI 面板会在后台自动进行版本检测（12 小时缓存节流，网络异常静默降级）。

## 配置与环境变量

本地数据保存在系统配置目录下的 `qoder-switch/`（可通过 `QSW_CONFIG_DIR` 覆盖）：

- `accounts.json`：已保存账号、额度缓存与工具设置（类 Unix 下以 `0600` 权限写入）。
- `update-check.json`：最近一次版本检测缓存。

| 环境变量 | 说明 |
| --- | --- |
| `QODER_PERSONAL_ACCESS_TOKEN` | Qoder CLI 读取的个人访问令牌（进程级优先于 User 级） |
| `QSW_CONFIG_DIR` | 自定义配置与缓存存储目录 |
| `QSW_LANG` | 临时覆盖界面语言（`zh` / `en`） |
| `QSW_NO_UPDATE_CHECK` | 设为 `1` / `true` / `yes` 关闭自动后台更新检测 |
| `GITHUB_TOKEN` / `GH_TOKEN` | 可选，用于提高请求 GitHub Releases API 的速率限制 |
