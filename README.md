# qsw (qoder-switch)

Qoder CLI 多账号 Personal Access Token (PAT) 积分查看与切换工具，使用 Rust 编译为单个独立可执行文件，支持 **国际版 (`openapi.qoder.sh`)** 与 **国内版 (`openapi.qoder.com.cn`)** 以及自动识别 (`auto`)。

## 安装与构建

```powershell
cargo install --path .
```

或者仅构建发布版二进制：

```powershell
cargo build --release
```

Windows 的输出是 `target/release/qsw.exe`，macOS 的输出是 `target/release/qsw`。

### 下载 GitHub 自动构建的版本

推送到 `main` 时会自动打包。也可以打开对应工作流，点击 **Run workflow** 手动构建。构建成功后，在本次运行的 **Artifacts** 区域下载对应文件。

| 系统 | 下载文件 | 工作流 |
| --- | --- | --- |
| Windows x64 | `qsw-windows-x64.zip` | [Package Windows x64](https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-windows.yml) |
| Mac Intel | `qsw-macos-x64.tar.gz` | [Package macOS](https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-macos.yml) |
| Mac M 系列（Apple Silicon） | `qsw-macos-arm64.tar.gz` | [Package macOS](https://github.com/guiqingle520/qoderSwitchCountTool/actions/workflows/package-macos.yml) |

每个压缩包只包含程序和 `README.md`。解压后，在 Windows PowerShell 中运行 `./qsw.exe`，在 macOS 终端中进入解压目录并运行 `./qsw`。

## 快速开始

### 1. 添加多个 Key

```powershell
# 交互式遮罩输入（推荐，不留命令行历史）
qsw add work

# 指定区域与备注
qsw add cn1 --key pt-xxxx --region cn --note "国内账号"

# 通过管道从 stdin 传入（使用 --key -）
"pt-xxxx" | qsw add intl1 --key - --region global
```

### 2. 批量导入 Key

支持文本（每行一个 `key`、`name=key`、`name,key,region,note`）或 JSON 数组：

```powershell
qsw import .\keys.txt
```

### 3. 查看所有账号积分

```powershell
# 实时并发查询并展示彩色进度条与表格
qsw ls

# 启动交互式 TUI 面板（方向键移动，Enter 切换，b 选最多积分，x 直接启动 qodercli）
qsw
```

### 4. 切换账号或单次启动 qodercli

Windows 可通过 `qsw use`、`qsw auto` 和 `qsw clear` 修改用户级环境变量。Windows 和 macOS 都可以用 `qsw run` 为本次启动的 `qodercli` 指定账号。

```powershell
# 全局切换 User 级 QODER_PERSONAL_ACCESS_TOKEN
qsw use work

# 自动切换到剩余积分最多的健康账号
qsw auto

# 清除全局 PAT，恢复 ~/.qoder 本地浏览器登录
qsw clear

# 不修改全局环境变量，临时使用指定账号或最多积分账号启动 qodercli
qsw run work
qsw run --best
qsw run --browser
qsw run work -- -p "你好"
```

macOS 可以在当前 zsh 或 Bash 窗口内切换。以下命令假设你在 `qsw` 的解压目录中：

```sh
# 在当前终端使用 work 账号
eval "$(./qsw env work --shell bash)"

# 清除当前终端的 PAT，恢复浏览器登录
eval "$(./qsw env --clear --shell bash)"
```

### 5. 让 Windows PowerShell 窗口立即同步切换（推荐）

由于子进程无法直接修改父终端的进程级环境变量，建议执行一次安装命令将 `qsw` 包装函数写入你的 PowerShell `$PROFILE`（幂等更新）：

```powershell
qsw init powershell --install
. $PROFILE
```

此后每次执行 `qsw use` / `qsw auto` / `qsw clear` / TUI 内按 `Enter` 或 `b`，当前终端的 `$env:QODER_PERSONAL_ACCESS_TOKEN` 都会立即同步生效。

如果不修改 `$PROFILE`，也可以手动在当前终端执行：

```powershell
# PowerShell
qsw env work --shell powershell | Invoke-Expression

# CMD（注意 Qoder CLI 要求 CMD 下变量值不能带引号，工具已自动处理）
for /f "delims=" %i in ('qsw env work --shell cmd') do %i
```

### 6. 中英文界面切换

工具默认使用简体中文界面，支持以下三种方式切换中英文：

```powershell
# 查看或持久化默认界面语言（zh / en）
qsw lang
qsw lang en
qsw lang zh

# 临时单次覆盖语言（也支持环境变量 QSW_LANG=en）
qsw ls --lang en
```

在交互式 TUI 面板中，直接按 **`l`** 键即可一键实时切换中英文并自动持久化保存。

### 7. 状态排查与诊断

```powershell
qsw status --verify-cli
qsw doctor
qsw doctor work --raw
```
