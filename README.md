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

- **多区域并发查询**：实时并发查询所有账号的套餐额度、加油包、组织资源包与到期时间，`auto` 区域自动探测并缓存所属区；批量刷新内置并发上限（6 路），避免触发服务端限流。
- **CLI 与交互式 TUI**：提供 `qsw ls` 彩色表格 / JSON 输出以及全屏 TUI 面板，支持中英文界面一键实时切换。
- **灵活切换与隔离启动**：支持修改 Windows User 级环境变量、生成 PowerShell / Bash / CMD 会话片段，以及通过 `qsw run` 临时注入或清除 PAT 启动 `qodercli`。
- **安全导入与诊断**：支持无回显密钥录入与多格式批量导入；内置 `qsw status` 与 `qsw doctor --raw` 脱敏排查端点连通性。
- **本地密钥加密**：Windows 下 `accounts.json` 中的 PAT 经 DPAPI 透明加密后落盘，兼容旧版明文配置平滑迁移；写入全程原子替换。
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

Windows 下，将 `qsw.exe` 放在常用目录并打开面板一次，工具会自动把该目录加入当前用户的 `PATH`。之后新开终端即可直接运行 `qsw`。macOS 下，可将二进制文件放入已有的 `PATH` 目录，或在解压目录运行 `./qsw`。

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
| `qsw export` | — | `--format csv\|json`、`--region all\|global\|cn`、`-o 文件` | 从缓存导出脱敏额度报表，默认 CSV 输出到终端 |
| `qsw ls` | `list` | `--json`、`--no-refresh`、`--sort <remaining\|name\|usage\|region>`、`--region <all\|global\|cn>` | 查询并展示账号积分列表（`--region` 按区域范围过滤） |
| `qsw add [NAME]` | — | `--key <KEY\|->`、`--region <auto\|global\|cn>`、`--base-url`、`--note`、`--no-verify`、`--force` | 添加新账号（省略 `--key` 进入遮罩输入） |
| `qsw import <FILE>` | — | `--region <auto\|global\|cn>`、`--no-verify`、`--force` | 从文本或 JSON 文件批量导入账号 |
| `qsw edit <NAME>` | — | `--key`、`--region`、`--base-url`、`--clear-base-url`、`--note` | 修改已有账号配置 |
| `qsw rename <OLD> <NEW>` | — | — | 重命名账号别名 |
| `qsw rm <NAME>` | `remove`, `del` | — | 删除已保存账号 |
| `qsw use [NAME]` | `switch` | `--best`、`--region <all\|global\|cn>` | 切换 Windows User 级 PAT 至指定账号；`--best` 时在 `--region` 范围内择优 |
| `qsw auto` | — | `--region <all\|global\|cn>` | `qsw use --best` 的快捷方式（`--region` 限定择优范围） |
| `qsw clear` | `logout` | `--region <all\|global\|cn>` | 清除 User 级 PAT（默认 `all` 同时清除国际版/国内版），恢复 `~/.qoder` / `~/.qoder-cn` 浏览器登录 |
| `qsw run [NAME]` | — | `--best`、`--browser`、`--user`、`--region <auto\|global\|cn>`、`-d/--dir <DIR>`、`--pick`、`-- <ARGS>...` | 按区域启动 `qodercli` 或 `qoderclicn`，凭据仅注入本次启动的进程 |
| `qsw env [NAME]` | — | `--clear`、`--region <all\|global\|cn>`、`--shell <powershell\|cmd\|bash>` | 输出在当前 Shell 设置或清除对应区域 PAT 的语句 |
| `qsw init <SHELL>` | — | `--install`、`--profile-path <PATH>` | 输出 Shell 包装脚本或安装到 PowerShell Profile |
| `qsw status` | `current` | `--verify-cli`、`--json` | 查看当前生效认证源与环境变量同步状态 |
| `qsw doctor [NAME]` | — | `--raw` | 诊断 `qodercli` 路径、OpenAPI 连通性与脱敏接口响应 |
| `qsw lang [zh\|en]` | — | — | 查看或持久化默认界面语言 |
| `qsw update` | `upgrade` | `--check`、`--version <TAG>`、`--force` | 检测 GitHub 新版本或原地在线更新 |

### 区域参数：`Region` 与 `RegionScope`

`qsw` 区分两种区域语义，避免 `--region auto` 语义过载：

- **账号区域（`Region`：`auto` / `global` / `cn`）** —— 用于 `qsw add` / `import` / `edit` / `run`，描述单个账号归属；`auto` 表示联网自动探测。
- **范围筛选（`RegionScope`：`all` / `global` / `cn`）** —— 用于 `qsw ls` / `use` / `auto` / `clear` / `env`，描述一次操作覆盖哪些区域；`all` 表示不限定区域。**`auto` 仍作为 `all` 的向后兼容别名可用。**

```powershell
# 只看国内版账号
qsw ls --region cn

# 只在国际版账号里挑选剩余积分最多的健康账号并切换
qsw auto --region global
qsw use --best --region cn
```

可直接下载 [UTF-8 导入模板](https://raw.githubusercontent.com/guiqingle520/qoderSwitchCountTool/main/assets/qsw-import-template.txt)。在 TUI 导入窗口按 `Ctrl+S` 也可将模板保存到当前目录。

`qsw import` 支持以下格式（文本格式自动忽略 `#`、`//` 注释行）：

- 每行单个密钥：`pt-xxxx`
- 键值对：`work=pt-xxxx`
- 逗号分隔：`cn-dev, pt-xxxx, cn, 备注信息`
- JSON 数组：字符串数组或包含 `name`、`key`/`token`/`personal_token`、`region`、`note` 的对象数组

## Shell 集成

### Windows Orca 的 Qoder CLI 入口

在 Orca 打开 **Settings → Agents**，分别展开两个 Agent。在 **命令**（Command）填新版 `qsw.exe` 的绝对路径，在 **参数**（Arguments）填该入口对应的参数。

| Orca Agent | 命令（示例路径） | 参数 |
| --- | --- | --- |
| Qoder CLI | `C:\Tools\qsw\qsw.exe` | `run --user --region global --` |
| Qoder CLI China | `C:\Tools\qsw\qsw.exe` | `run --user --region cn --` |

`--` 后的参数会交给 Qoder CLI。例如，启用 YOLO 模式时，在对应的 **参数** 末尾追加 ` --yolo`。

使用 Orca 的 **CLI** 入口启动。每次启动时，`qsw` 从 Windows 用户级环境读取所选地区的当前 PAT。用 TUI 或 `qsw use` 换号后，下次启动对应入口即可使用新的 PAT。若该地区没有设置 PAT，Qoder CLI 会使用本地浏览器登录。配置界面只需填写启动命令。

### Windows PowerShell

将自动同步函数写入 `$PROFILE`（自动覆盖 Windows PowerShell 5.1 与 PowerShell 7+ 配置文件，幂等更新）。安装后不仅**每次新开 PowerShell 终端启动时会自动从 User 注册表同步最新双区域 PAT（无需重启 Orca / IDE）**，此后执行 `qsw use` / `qsw auto` / `qsw clear` 或在 TUI 中切换后，当前终端的 `$env:QODER_PERSONAL_ACCESS_TOKEN`（国际版 `qodercli`）与 `$env:QODERCN_PERSONAL_ACCESS_TOKEN`（国内版 `qoderclicn`）也会立即同步：

```powershell
qsw init powershell --install
. $PROFILE
```

不修改 `$PROFILE` 时，可在当前会话手动生效：

```powershell
qsw env work --shell powershell | Invoke-Expression
```

### Windows CMD

`qsw use` 切换 Windows User 级 PAT。已有的 CMD 窗口可能继续使用旧的进程级 PAT。要按 User 级设置立即启动国际版，可直接运行 `qsw run --user --region global`（国内版用 `cn`）。

如果需要在当前 CMD 直接运行 `qodercli`，先同步对应区域：

```bat
for /f "delims=" %i in ('qsw env --region global --shell cmd') do @%i
qsw status
```

### Windows Git Bash（Orca 等内置 Bash 终端）

若你通过 Git Bash 或 Orca 内置 Bash 窗口运行 `qodercli` / `qoderclicn`，可将同步脚本一键写入 `~/.bash_profile`（及已存在的 `~/.bashrc`）；此后**每次新开 Git Bash 窗口时会自动从 User 注册表同步最新双区域 PAT**：

```sh
qsw init bash --install
source ~/.bash_profile
```

### macOS (zsh / Bash)

```sh
# 在当前终端使用指定账号
eval "$(qsw env work --shell bash)"

# 清除当前终端两个区域的 PAT，恢复 ~/.qoder / ~/.qoder-cn 浏览器登录
eval "$(qsw env --clear --shell bash)"
```

## TUI 快捷键

| 按键 | 操作 |
| --- | --- |
| `Tab` / `←` / `→` / `1` / `2` | 切换 **Qoder (国际版)** / **Qoder CN (国内版)** 区域页签 |
| `↑` / `↓` 或 `k` / `j` | 上下移动当前页签中选中的账号 |
| `Enter` | 切换当前页签对应区域的 User 级 PAT 至选中账号 |
| `x` | 弹出工作目录选择框（支持输入路径、最近目录、目录浏览与 `Ctrl+O` 系统文件夹选择器），按账号区域启动 `qodercli` 或 `qoderclicn` |
| `Ctrl+V` / 鼠标粘贴 | 在「新增账号」与「选择启动目录」弹窗输入框中粘贴。目录弹窗粘贴会**整体替换**原输入（无需先 `Ctrl+U`），自动清洗换行与外层引号（兼容 Windows 资源管理器「复制文件地址」），若结果为有效目录则同步刷新下方目录浏览区；新增账号弹窗过滤换行并去除首尾空白 |
| `b` | 自动切换至当前页签内剩余积分最多的健康账号 |
| `m` / `Esc` | 勾选或取消勾选当前行 / 清空勾选。改变筛选、搜索或切换页签也会清空勾选 |
| `r` | 有勾选时只刷新勾选账号（不触发自动切换），否则并发刷新全部账号 |
| `g` | 批量改区域。←→ 选择国际、国内或自动，↑↓ 核对列表，按 y 确认。区域改变后清空原额度历史与资料缓存，保留自定义地址，按 r 重新查询 |
| `/` | 按别名或邮箱实时搜索，Enter 保留搜索，Esc 撤销输入 |
| `f` | 循环筛选全部、健康（刷新成功且未超额、有余额）、有附加包、7 天内到期。可叠加搜索，列表中按 Esc 清除全部条件 |
| `Space` | 展开主套餐、加油包、组织包的剩余量、总量和各自到期日。↑↓ 切换账号，Space 或 Esc 收起。未提供的日期不会套用账号周期 |
| `a` | 新增账号（默认选中当前页签区域；`Tab` 切字段，`←`/`→`/`空格` 切区域，`Ctrl+R` 切换密钥显隐，`Enter` 保存） |
| `i` | 从 UTF-8 文本、CSV 或 JSON 批量导入账号。Windows 和 macOS 可按 `Ctrl+O` 选择文件，也可输入或用 `Ctrl+V` 粘贴路径。按 `Enter` 验证并导入。未注明区域的条目使用当前页签，重复条目会被跳过 |
| `d` / `Delete` | 有勾选时删除勾选账号，否则删除当前行。批量删除须按 y 确认，Esc 取消。不会修改环境变量 |
| `s` | 循环切换排序方式（剩余积分 / 别名 / 使用率 / 区域） |
| `c` | 清除当前页签对应区域的 User 级 PAT（`QODER_PERSONAL_ACCESS_TOKEN` 或 `QODERCN_PERSONAL_ACCESS_TOKEN`） |
| `u` | 检查新版本，或重新打开更新确认窗口 |
| `p` | 打开网络代理设置 |
| `l` | 切换简体中文 / English 界面并保存 |
| `?` | 打开全量快捷键与状态符号图例帮助浮层 |
| `q` / `Esc` / `Ctrl+C` | 退出面板 |

### 额度趋势与今日增量

每个账号在本地保留最近 300 次成功查询的额度快照。详情栏和空格弹窗用小图展示最近 24 小时内同一额度周期的累计消耗，按采样先后排列。跨度至少 5 分钟后显示平均每小时消耗，按总余额和正消耗速度预估耗尽时间。预测假设速度不变，未考虑未来续期或加包。

顶栏的「今日」汇总当前列表中从本地当天首次观测起的已用增量，包含可用附加包。跨午夜、额度重置或分包容量变化的区间不计入，实际用量可能更高。`—` 表示缺少可比较的数据，`(2/3)` 表示列表中有 2 个账号可计算。删除账号会一并删除其历史。

### 脱敏导出

```sh
qsw export -o credits.csv
qsw export --format json --region cn -o credits-cn.json
```

仅读取本地缓存，不触发刷新。文件已存在时拒绝覆盖。不指定 `-o` 时写到标准输出。报表使用配置顺序编号，包含区域、总量、已用、剩余、今日增量、到期和查询时间。不会导出别名、邮箱、令牌、备注或接口地址。空值表示无可用数据。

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

TUI 检测到新版本会显示当前和可用版本。按 `y` 确认安装，或按 `n` / `Esc` 稍后再说。稍后可按 `u` 重新打开确认窗口。

## 配置与环境变量

本地数据保存在系统配置目录下的 `qoder-switch/`（可通过 `QSW_CONFIG_DIR` 覆盖）：

- `accounts.json`：已保存账号、额度缓存与工具设置（类 Unix 下以 `0600` 权限写入）。
- `update-check.json`：最近一次版本检测缓存。

### 面板刷新和窗口

退出面板后，在 `accounts.json` 的 `settings` 对象中修改以下字段，保留其他设置。下次启动生效。

| 字段 | 默认值 | 作用 |
| --- | --- | --- |
| `refresh_secs` | `300` | 自动刷新间隔（秒）。设为 `0` 只在启动或手动刷新时查询。编辑时暂停定时刷新 |
| `auto_switch` | `false` | Windows 下设为 `true`，允许刷新后自动更改当前区域的用户级 PAT |
| `auto_resize` | `true` | 启动时尝试放大窗口，设为 `false` 保留原尺寸 |
| `min_cols` / `min_rows` | `144` / `36` | 目标最小列数和行数，受终端和屏幕限制 |

顶栏按当前区域显示提醒。生效账号的可用主套餐、加油包和组织包合计使用率达到 80% 时标黄，达到 95% 时标红。账号周期剩余 7 天内标黄，3 天内标红。周期结束时间推后且已用量下降时，列表标记「新」至下次刷新。

自动切换仅在完整刷新成功确认当前账号总容量大于零、总余额为零时触发。候选来自当前区域全部刷新成功、有余额且未超额的账号，按剩余积分择优，不受搜索和筛选影响。当前进程令牌与用户级令牌冲突时跳过。已打开的终端仍需同步环境变量。

### 网络代理

运行 `qsw` 后按 `p`。用 `←` / `→` 切换模式，按 `Enter` 保存，或按 `Esc` 取消。

- **跟随环境（默认）** 使用 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 和 `NO_PROXY` 环境变量。
- **手动配置** 按 `Tab` 切换输入框。填写带端口的 HTTP、HTTPS、SOCKS5 或 SOCKS5H 地址，例如 `http://127.0.0.1:7890`。支持 `用户名:密码@`，其中的特殊字符需用百分号编码。地址默认隐藏，按 `F2` 切换显隐。
- **直连** 忽略代理环境变量。

手动模式的绕过规则可以用逗号或换行分隔。`example.com` 匹配该域名及其子域名，`127.0.0.1` 精确匹配 IP，`*.example.com` 匹配子域名，单独的 `*` 绕过所有地址。

设置保存到 `accounts.json`，适用于 qsw 发出的 OpenAPI 请求和 GitHub 更新请求。qsw 启动的 `qodercli` / `qoderclicn` 使用各自的代理设置。Windows 上的代理地址随配置使用 DPAPI 加密。

### 密钥本地加密（Windows DPAPI）

在 Windows 上，持久化到 `accounts.json` 的 PAT 密钥会通过系统 DPAPI（`CryptProtectData` / `CryptUnprotectData`）透明加密，磁盘上形如 `dpapi:v1:<base64>`：

- **透明**：加解密只在读写配置文件时发生，内存中的密钥与所有 CLI / TUI 输出始终是明文，无需额外解锁步骤。
- **绑定当前用户**：DPAPI 密文只能由同一 Windows 用户在同一台机器上解密，复制 `accounts.json` 到其他账户也无法还原密钥。
- **平滑迁移**：旧版明文 `accounts.json` 可直接加载，下一次保存时自动升级为加密格式。
- **非 Windows 平台**不做 DPAPI 加密，继续依赖 `0600` 文件权限保护明文密钥。

写入采用「唯一临时文件（文件名含 PID + 纳秒时间戳 + 递增序号）+ 原子替换」策略：Windows 使用 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`，其余平台使用 `fs::rename`，确保异常中断或多进程并发写不会损坏原配置文件。

| 环境变量 | 说明 |
| --- | --- |
| `QODER_PERSONAL_ACCESS_TOKEN` | 国际版 Qoder CLI（`qodercli`）读取的个人访问令牌（进程级优先于 User 级） |
| `QODERCN_PERSONAL_ACCESS_TOKEN` | 国内版 Qoder CLI（`qoderclicn`）读取的个人访问令牌（进程级优先于 User 级） |
| `QSW_CONFIG_DIR` | 自定义配置与缓存存储目录 |
| `QSW_LANG` | 临时覆盖界面语言（`zh` / `en`） |
| `QSW_NO_UPDATE_CHECK` | 设为 `1` / `true` / `yes` 关闭自动后台更新检测 |
| `GITHUB_TOKEN` / `GH_TOKEN` | 可选，用于提高请求 GitHub Releases API 的速率限制 |

## 维护者发版

使用 PowerShell 7.4+、Git、Rust（含 Clippy）、tar 和已登录的 GitHub CLI。先在 `main` 上检查并暂存要发布的改动。未暂存或未跟踪的文件会阻止正式发版。若改过 Cargo 文件，请先单独提交它们。

| 命令 | 作用 |
| --- | --- |
| `pwsh -File scripts/release.ps1 -DryRun` | 预览下一个补丁版本及工作区状态，不改文件，不联网 |
| `pwsh -File scripts/release.ps1` | 自动递增补丁版本并正式发布。可加 `-Version 0.8.0` 指定更高的稳定版本 |
| `pwsh -File scripts/release.ps1 -Resume v0.7.11` | 续查远端标签对应的流水线。已发布则只核验文件 |
| `pwsh -File scripts/release.ps1 -Resume v0.7.11 -Recover` | 检查失败日志后，使用同一提交的 CI 产物手动恢复发布 |
| `pwsh -File scripts/test-release.ps1` | 在临时本地仓库离线演练，模拟 GitHub 和 Cargo |

正式发版会同步更新 `Cargo.toml` 和 `Cargo.lock`，运行测试和 Clippy，通过后提交暂存内容并原子推送分支及标签。测试失败时还原版本文件。推送失败时保留本地提交和标签，确认远端状态后可用 `git push --atomic origin HEAD:refs/heads/main refs/tags/v0.7.11` 重试原推送，替换成实际标签。

每次普通等待最多重跑一次失败任务。默认等 90 分钟，可用 `-TimeoutMinutes` 调整。超时不会取消 CI。恢复模式要求 Windows 的 Release 构建产物，macOS 可复用同一提交在 main 上测试通过的 Package macOS 产物。三个压缩包齐全且文件列表符合预期才会生成 `SHA256SUMS.txt` 并创建 Release。发布后逐项比对 GitHub 返回的 SHA-256，发现不一致即报错。
