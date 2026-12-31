# Makes the draft release v<number> from the two builds. A draft of that number that is there
# already gets the new files and commit and keeps its text. Published releases are never changed.
param(
    [Parameter(Mandatory = $true)][AllowEmptyString()][string]$Version,
    # Only check that the number can be used.
    [switch]$CheckOnly,
    # The full commit the builds were made from.
    [string]$Commit,
    # The folder with haven-windows.zip and haven-linux.tar.gz.
    [string]$Downloads
)
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    $output = & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "failed: $Program $($Arguments -join ' ')" }
    return $output
}

if ($Version -cnotmatch '\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\z') {
    throw "`"$Version`" is not a version number. Give three numbers with dots and no `"v`" in front, for example 0.1.0."
}
$tag = "v$Version"

$list = Invoke-Checked gh @('release', 'list', '--limit', '1000', '--json', 'tagName,isDraft,publishedAt') | Out-String | ConvertFrom-Json
$releases = @(foreach ($release in $list) { $release })
$same = @($releases | Where-Object { $_.tagName -ceq $tag })
if (@($same | Where-Object { -not $_.isDraft }).Count -gt 0) {
    throw "Release $tag is published already. Choose a higher number."
}
$refs = Invoke-Checked gh @('api', "repos/{owner}/{repo}/git/matching-refs/tags/$tag") | Out-String | ConvertFrom-Json
foreach ($ref in $refs) {
    if ($ref.ref -ceq "refs/tags/$tag") {
        throw "The tag $tag exists already. Choose another number, or delete the tag first."
    }
}
if ($same.Count -gt 1) {
    throw "There are $($same.Count) drafts of $tag. Delete all but one on the Releases page."
}
if ($CheckOnly) {
    Write-Host "$tag can be used."
    return
}
if (-not $Commit -or -not $Downloads) { throw '-Commit and -Downloads are needed' }

$work = Join-Path ([IO.Path]::GetTempPath()) ('haven-draft-' + [IO.Path]::GetRandomFileName())
$null = New-Item -ItemType Directory -Force -Path $work
$utf8 = New-Object Text.UTF8Encoding $false
try {
    $files = @()
    $sums = ''
    foreach ($pair in @(
            @('haven-windows.zip', "haven-$Version-windows-x64.zip"),
            @('haven-linux.tar.gz', "haven-$Version-linux-x64.tar.gz"))) {
        $from = Join-Path $Downloads $pair[0]
        if (-not (Test-Path -LiteralPath $from -PathType Leaf)) { throw "missing: $from" }
        $to = Join-Path $work $pair[1]
        Copy-Item -LiteralPath $from -Destination $to
        $hash = (Get-FileHash -LiteralPath $to -Algorithm SHA256).Hash.ToLowerInvariant()
        $sums += "$hash  $($pair[1])`n"
        $files += $to
    }
    $sumFile = Join-Path $work 'SHA256SUMS.txt'
    [IO.File]::WriteAllText($sumFile, $sums, $utf8)
    $files += $sumFile

    if ($same.Count -eq 1) {
        Invoke-Checked gh (@('release', 'upload', $tag) + $files + '--clobber')
        Invoke-Checked gh @('release', 'edit', $tag, '--target', $Commit)
        Write-Host "The draft $tag has the new files; its text is as it was."
        return
    }

    $last = @($releases |
            Where-Object { -not $_.isDraft -and $_.tagName -cmatch '\Av[0-9]+\.[0-9]+\.[0-9]+\z' } |
            Sort-Object publishedAt -Descending) | Select-Object -First 1
    if ($last) {
        [Console]::OutputEncoding = $utf8
        $subjects = @(Invoke-Checked git @('log', '--no-merges', '--reverse', '--format=%s', "refs/tags/$($last.tagName)..$Commit"))
        $text = @()
        foreach ($section in @(@('feat', 'New'), @('fix', 'Fixed'))) {
            $pattern = '\A' + $section[0] + '(\([^)]*\))?!?:\s*(.+)\z'
            $found = @($subjects | Where-Object { $_ -cmatch $pattern } |
                    ForEach-Object { '- ' + ($_ -creplace $pattern, '$2') })
            if ($found.Count -gt 0) { $text += @("## $($section[1])") + $found + '' }
        }
        if ($text.Count -eq 0) { $text = @('(Write here what changed.)') }
    }
    else {
        $text = @(
            'haven is a radial menu: press a hotkey, move the mouse towards an item, and it starts.'
            ''
            '## In this release'
            '- (write here what haven can do)'
            ''
            '## How to run'
            "- Windows: unpack haven-$Version-windows-x64.zip and start haven.exe."
            "- Linux (KDE Plasma): unpack haven-$Version-linux-x64.tar.gz and start haven."
        )
    }
    $notes = Join-Path $work 'notes.md'
    [IO.File]::WriteAllText($notes, (($text -join "`n") + "`n"), $utf8)
    Invoke-Checked gh (@('release', 'create', $tag) + $files +
        @('--draft', '--target', $Commit, '--title', "haven $Version", '--notes-file', $notes))
    Write-Host "The draft $tag is ready. Read its text on the Releases page and publish it."
}
finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
