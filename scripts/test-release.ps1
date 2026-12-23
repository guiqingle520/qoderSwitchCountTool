#requires -Version 7.4
# Offline integration test. Use real Git with local file remotes and stub all GitHub and Cargo calls.
$ErrorActionPreference = 'Stop'
$root = (New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot "../target/release-test-$([guid]::NewGuid())") -Force).FullName
$remote = Join-Path $root remote.git
$work = Join-Path $root work
$fixtures = Join-Path $root fixtures
$gitPath = (Get-Command git -CommandType Application | Select-Object -First 1).Source
$state = @{}
$state.attempt = 1
$state.failTests = $true
$state.recovering = $false
$state.published = $false
$state.badHash = $false
function Assert-ReleaseTest($Condition, $Message) { if (!$Condition) { throw $Message } }
function Start-Sleep { }
function cargo {
    $global:LASTEXITCODE = 0
    if ($args[0] -eq 'test' -and $state.failTests) { $global:LASTEXITCODE = 1 }
    if ($args[0] -eq 'clippy') {
        Assert-ReleaseTest (($args -join ' ') -eq 'clippy --locked --bins -- -D warnings') "Invalid Clippy invocation $args"
    }
}
function git {
    if ($args[0] -eq 'remote' -and $args[1] -eq 'get-url') {
        $global:LASTEXITCODE = 0
        return 'https://github.com/test/fixture.git'
    }
    & $gitPath @args
}
function gh {
    $global:LASTEXITCODE = 0
    $cmd = $args -join ' '
    $sha = & $gitPath rev-parse HEAD
    switch -Wildcard ($cmd) {
        'release list *' { if ($state.published) { return 'v0.7.11' }; return }
        'auth status' { return }
        'repo view *' { return 'test/fixture' }
        'run list *' {
            Assert-ReleaseTest ($cmd.Contains('--json databaseId,headBranch,headSha,attempt,status,conclusion,url')) 'Broken JSON flags'
            $result = if ($state.attempt -gt 1 -and !$state.recovering) { 'success' } else { 'failure' }
            return ConvertTo-Json -AsArray -InputObject @{databaseId=10;headBranch='v0.7.11';headSha=$sha;attempt=$state.attempt;status='completed';conclusion=$result;url='local'}
        }
        'run rerun 10 --failed' { $state.attempt++; return }
        'api */artifacts' { return '{"artifacts":[{"name":"release-qsw-macos","expired":false}]}' }
        'run download 10 *' {
            $filter = if ($cmd.Contains('release-windows-x64')) { '*.zip' } else { '*.tar.gz' }
            Copy-Item (Join-Path $fixtures $filter) -Destination $args[-1]
            return
        }
        'release create *' {
            Assert-ReleaseTest ($args.Count -eq 11 -and $cmd.Contains('--verify-tag')) 'Incomplete release'
            Copy-Item -LiteralPath $args[-1] -Destination $fixtures -Force
            $state.published = $true
            return
        }
        'release download *' {
            New-Item -ItemType Directory -Path $args[-1] | Out-Null
            Copy-Item (Join-Path $fixtures SHA256SUMS.txt) -Destination $args[-1]
            return
        }
        'api */releases/tags/*' {
            $assets = foreach ($f in Get-ChildItem $fixtures -File -Filter '*.*' | Where-Object Name -Match '^(qsw-|SHA256)') {
                $digest=(Get-FileHash $f.FullName).Hash.ToLowerInvariant()
                if ($state.badHash -and $f.Name.EndsWith('.zip')) { $digest='0'*64 }
                @{name=$f.Name;size=$f.Length;digest="sha256:$digest"}
            }
            return ConvertTo-Json -Depth 4 -InputObject @{tag_name='v0.7.11';assets=$assets;html_url='fixture'}
        }
        default { throw "Unexpected gh command: $cmd" }
    }
}
try {
    New-Item -ItemType Directory -Path $fixtures, "$work/scripts" | Out-Null
    Copy-Item "$PSScriptRoot/release.ps1" "$work/scripts"
    "[package]`nname = `"qoder-switch`"`nversion = `"0.7.10`"" | Set-Content "$work/Cargo.toml"
    "[[package]]`nname = `"qoder-switch`"`nversion = `"0.7.10`"" | Set-Content "$work/Cargo.lock"
    Push-Location $work
    try {
        git init --quiet --bare $remote
        git init --quiet -b main
        git config user.email test@example.invalid
        git config user.name Test
        git config commit.gpgsign false
        git config tag.gpgsign false
        git remote add origin $remote
        'target/' | Set-Content .gitignore
        git add .
        git commit -qm seed
        git push -q origin main
        'fixture' | Set-Content README.md
        git add README.md
        try { & ./scripts/release.ps1; throw 'Expected test failure' }
        catch { if ($_.Exception.Message -notlike 'cargo test *failed*') { throw } }
        Assert-ReleaseTest ((git diff --cached --name-only) -eq 'README.md' -and !(git diff --name-only)) 'Failed rollback'
        $state.failTests = $false
        Push-Location $fixtures
        try {
            'binary' | Set-Content qsw.exe
            Copy-Item qsw.exe qsw
            'docs' | Set-Content README.md
            Compress-Archive qsw.exe,README.md qsw-windows-x64.zip
            tar -czf qsw-macos-x64.tar.gz qsw README.md
            Copy-Item qsw-macos-x64.tar.gz qsw-macos-arm64.tar.gz
            $lines = foreach ($file in Get-ChildItem qsw-* -File) { "$((Get-FileHash $file).Hash.ToLowerInvariant())  $($file.Name)" }
            $lines | Set-Content SHA256SUMS.txt
        } finally { Pop-Location }
        & ./scripts/release.ps1
        Assert-ReleaseTest ($state.attempt -eq 2 -and (git rev-parse v0.7.11) -eq (git rev-parse origin/main)) 'Push or retry failed'
        foreach ($file in 'Cargo.toml','Cargo.lock') {
            Assert-ReleaseTest ((Get-Content $file -Raw).Contains('version = "0.7.11"')) "Incorrect version in $file"
        }
        $state.recovering = $true
        & ./scripts/release.ps1 -Resume v0.7.11 -Recover
        Assert-ReleaseTest $state.published 'Recovery skipped'
        $state.recovering = $false
        $state.badHash = $true
        try { & ./scripts/release.ps1 -Resume v0.7.11; throw 'Bad digest accepted' }
        catch { if ($_.Exception.Message -notlike 'Checksum mismatch*') { throw } }
        Write-Host 'Release tests passed'
    } finally { Pop-Location }
} finally {
    if ((Split-Path $root -Parent) -eq [IO.Path]::GetFullPath("$PSScriptRoot/../target") -and (Split-Path $root -Leaf) -match '^release-test-[a-f0-9-]{36}$') {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
