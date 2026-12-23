#requires -Version 7.4
[CmdletBinding(DefaultParameterSetName='New')]
param(
    [Parameter(ParameterSetName='New', Position=0)]
    [ValidatePattern('^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$')]
    [string]$Version,
    [Parameter(ParameterSetName='New')][switch]$DryRun,
    [Parameter(ParameterSetName='Existing', Mandatory)]
    [ValidatePattern('^v\d+\.\d+\.\d+$')][string]$Resume,
    [Parameter(ParameterSetName='Existing')][switch]$Recover,
    [ValidateRange(1,240)][int]$TimeoutMinutes = 90
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$archives = @('qsw-macos-arm64.tar.gz','qsw-macos-x64.tar.gz','qsw-windows-x64.zip')
$utf8 = [Text.UTF8Encoding]::new($false)

function Invoke-Checked {
    $Program, $Arguments = $args
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $($Arguments -join ' ') failed ($LASTEXITCODE)" }
}

function Get-TagCommit($Tag) {
    $refs = @(Invoke-Checked git ls-remote origin "refs/tags/$Tag" "refs/tags/$Tag^{}")
    if ($refs.Count) { return ($refs[-1] -split '\s+')[0] }
}

function Get-PushRun($Workflow, $Ref, $Sha) {
    $runs = Invoke-Checked gh run list --workflow $Workflow --event push --commit $Sha --limit 50 --json 'databaseId,headBranch,headSha,attempt,status,conclusion,url' | ConvertFrom-Json
    $runs | Where-Object { $_.headBranch -ceq $Ref -and $_.headSha -eq $Sha } | Select-Object -First 1
}

function Wait-Release($Tag, $Sha) {
    $deadline = [datetime]::UtcNow.AddMinutes($TimeoutMinutes)
    $previousAttempt = 0
    $runId = $null
    while ([datetime]::UtcNow -lt $deadline) {
        $run = Get-PushRun release.yml $Tag $Sha
        if ($run -and !$runId) {
            $runId = $run.databaseId
            Write-Host $run.url
        }
        if ($runId -and $run.databaseId -ne $runId) { throw 'Release run changed. Check Actions before resuming.' }
        if ($run.status -eq 'completed' -and $run.attempt -gt $previousAttempt) {
            if ($run.conclusion -eq 'success') { return }
            if ($run.conclusion -notin 'failure','cancelled','timed_out') { throw "Stopped: $($run.conclusion)" }
            if ($Recover) { Publish-Recovered $Tag $Sha $runId; return }
            if ($previousAttempt) { throw "Retry failed. Inspect logs before using -Resume $Tag -Recover" }
            $previousAttempt = $run.attempt
            Write-Host 'Retrying failed jobs once...'
            Invoke-Checked gh run rerun $runId --failed
        }
        Start-Sleep -Seconds 15
    }
    throw "Wait timed out. CI may still be running. Use -Resume $Tag"
}

function Save-MacPackages($RunId) {
    # archive:false artifacts are raw tarballs. gh run download assumes a ZIP.
    # PowerShell 7.4+ preserves the native byte stream on file redirection.
    $items = Invoke-Checked gh api "repos/{owner}/{repo}/actions/runs/$RunId/artifacts" | ConvertFrom-Json
    foreach ($file in $archives[0..1]) {
        $item = @($items.artifacts | Where-Object { $_.name -ceq $file -and !$_.expired })
        if ($item.Count -ne 1) { throw "Missing or ambiguous artifact: $file" }
        $path = Join-Path $dist $file
        gh api "repos/{owner}/{repo}/actions/artifacts/$($item[0].id)/zip" > $path
        if ($LASTEXITCODE -ne 0 -or "sha256:$((Get-FileHash -LiteralPath $path).Hash)" -ne $item[0].digest) {
            throw "Artifact download or checksum failed: $file"
        }
    }
}

function Publish-Recovered($Tag, $Sha, $RunId) {
    # Windows package-only CI skips tests. Require its tested release artifact.
    Invoke-Checked gh run download $RunId --name release-windows-x64 --dir $dist
    $items = Invoke-Checked gh api "repos/{owner}/{repo}/actions/runs/$RunId/artifacts" | ConvertFrom-Json
    if ($items.artifacts | Where-Object { $_.name -eq 'release-qsw-macos' -and !$_.expired }) {
        Invoke-Checked gh run download $RunId --name release-qsw-macos --dir $dist
    } else {
        $mac = Get-PushRun package-macos.yml main $Sha
        if ($mac.conclusion -ne 'success') { throw 'No tested macOS packages for this commit.' }
        Save-MacPackages $mac.databaseId
    }
    $sums = foreach ($file in $archives) {
        $path = Join-Path $dist $file
        if ($file.EndsWith('.zip')) {
            $zip = [IO.Compression.ZipFile]::OpenRead($path)
            try {
                $names = $zip.Entries.FullName
                if ($zip.Entries | Where-Object Length -eq 0) { throw "Empty entry in $file" }
            } finally { $zip.Dispose() }
            $binary = 'qsw.exe'
        } else {
            $names = @(Invoke-Checked tar -tzf (Resolve-Path -LiteralPath $path -Relative))
            $binary = 'qsw'
        }
        if ($names.Count -ne 2 -or $binary -cnotin $names -or 'README.md' -cnotin $names) {
            throw "Unexpected contents in $file"
        }
        "$((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant())  $file"
    }
    $manifest = Join-Path $dist SHA256SUMS.txt
    [IO.File]::WriteAllText($manifest, ($sums -join "`n") + "`n", $utf8)
    if ((Get-TagCommit $Tag) -ne $Sha) { throw 'Remote tag changed.' }
    $paths = @($archives | ForEach-Object { Join-Path $dist $_ }) + $manifest
    # create refuses duplicate releases. Never overwrite published files.
    Invoke-Checked gh release create $Tag --verify-tag --title $Tag --generate-notes @paths
}

function Confirm-Release($Tag, $Sha) {
    if ((Get-TagCommit $Tag) -ne $Sha) { throw 'Remote tag changed.' }
    $release = Invoke-Checked gh api "repos/{owner}/{repo}/releases/tags/$Tag" | ConvertFrom-Json
    if ($release.draft -or $release.tag_name -cne $Tag) { throw 'Release not published.' }
    $check = Join-Path $dist verify
    Invoke-Checked gh release download $Tag --pattern SHA256SUMS.txt --dir $check
    $manifest = Join-Path $check SHA256SUMS.txt
    $lines = Get-Content -LiteralPath $manifest
    foreach ($file in ($archives + 'SHA256SUMS.txt')) {
        $asset = @($release.assets | Where-Object name -CEQ $file)
        if ($asset.Count -ne 1 -or $asset[0].size -le 0 -or $asset[0].digest -notmatch '^sha256:([a-f0-9]{64})$') {
            throw "Missing asset or digest: $file"
        }
        $hash = $Matches[1]
        if ($file -eq 'SHA256SUMS.txt') {
            if ((Get-FileHash -LiteralPath $manifest).Hash -ne $hash) { throw 'Manifest digest mismatch.' }
        } elseif ($lines.Count -ne 3 -or "$hash  $file" -cnotin $lines) { throw "Checksum mismatch: $file" }
    }
    Write-Host "Verified $($release.html_url)"
}

function New-VersionCommit($Next, $Toml, $Lock) {
    $files = @('Cargo.toml','Cargo.lock')
    $original = @($Toml,$Lock)
    $patterns = @('(?m)(^version = ")[^"]+(")', '(?m)(^name = "qoder-switch"\r?\nversion = ")[^"]+(")')
    try {
        for ($i=0; $i -lt 2; $i++) {
            $pattern = [regex]$patterns[$i]
            if (!$pattern.IsMatch($original[$i])) { throw "Missing version in $($files[$i])" }
            $updated = $pattern.Replace($original[$i], '${1}' + $Next + '${2}', 1)
            [IO.File]::WriteAllText((Join-Path $PWD $files[$i]), $updated, $utf8)
        }
        Invoke-Checked cargo test --locked | Out-Host
        Invoke-Checked cargo clippy --locked --bins '--' -D warnings | Out-Host
        Invoke-Checked git add '--' Cargo.toml Cargo.lock
        Invoke-Checked git commit -m "release: v$Next" | Out-Host
    } catch {
        for ($i=0; $i -lt 2; $i++) {
            [IO.File]::WriteAllText((Join-Path $PWD $files[$i]), $original[$i], $utf8)
        }
        Invoke-Checked git restore --staged '--' Cargo.toml Cargo.lock
        throw
    }
}

Push-Location (Join-Path $PSScriptRoot '..')
$dist = $null
try {
    if (!$Resume) {
        $toml = [IO.File]::ReadAllText((Join-Path $PWD Cargo.toml))
        $lock = [IO.File]::ReadAllText((Join-Path $PWD Cargo.lock))
        if ($toml -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'Expected stable Cargo version.' }
        $current = [version]$Matches[1]
        if (!$Version) { $Version = "$($current.Major).$($current.Minor).$($current.Build + 1)" }
        if ([version]$Version -le $current) { throw "Version must exceed $current" }
        $tag = "v$Version"
        Write-Host "$current -> $tag"
        if ($DryRun) {
            Invoke-Checked git status --short
            Write-Host 'Preview only. Release includes staged changes and version files.'
            return
        }
        if ((Invoke-Checked git branch --show-current) -cne 'main') { throw 'Release from main only.' }
        if (Invoke-Checked git ls-files --others --exclude-standard) { throw "Stage, remove or ignore untracked files first." }
        if (Invoke-Checked git diff --name-only) { throw 'Stage or stash unstaged changes first.' }
        if (Invoke-Checked git diff --cached --name-only '--' Cargo.toml Cargo.lock) { throw 'Commit Cargo file changes first.' }
        if (Invoke-Checked git tag --list $tag) { throw "Local tag exists: $tag" }
    } else { $tag = $Resume }

    Invoke-Checked gh auth status | Out-Host
    $origin = Invoke-Checked git remote get-url origin
    $repo = Invoke-Checked gh repo view --json nameWithOwner --jq .nameWithOwner
    if (!$repo -or $origin -notmatch ("^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)" + [regex]::Escape($repo) + "(?:\.git)?$") -or
        (Invoke-Checked git remote get-url --push origin) -ne $origin) { throw 'GitHub CLI and origin must point to the same GitHub repository.' }
    $sha = Get-TagCommit $tag
    if ($Resume) {
        if (!$sha) { throw "Missing remote tag $tag" }
    } else {
        if ($sha) { throw "Remote tag exists: $tag" }
        Invoke-Checked git fetch origin main
        Invoke-Checked git merge-base --is-ancestor FETCH_HEAD HEAD
        New-VersionCommit $Version $toml $lock
        $sha = Invoke-Checked git rev-parse HEAD
        Invoke-Checked git tag $tag $sha
        Write-Host "Atomic push. If interrupted check origin, then resume with -Resume $tag"
        Invoke-Checked git push --atomic origin HEAD:refs/heads/main "refs/tags/$tag"
    }
    $dist = (New-Item -ItemType Directory -Path (Join-Path $PWD "target/release-check-$([guid]::NewGuid())") -Force).FullName
    $published = Invoke-Checked gh release list --limit 1000 --json tagName --jq '.[].tagName'
    if ($tag -cnotin $published) { Wait-Release $tag $sha }
    Confirm-Release $tag $sha
} finally {
    if ($dist -and (Split-Path $dist -Parent) -eq (Join-Path $PWD target) -and (Split-Path $dist -Leaf) -match '^release-check-[a-f0-9-]{36}$') {
        Remove-Item -LiteralPath $dist -Recurse -Force
    }
    Pop-Location
}
