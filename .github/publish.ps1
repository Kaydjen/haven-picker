# Publishes a build as release windows-<number>. It stays a draft until its file is uploaded,
# so a failure leaves the previous latest release as it was. Keeps the last 5 builds.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Notes,
    [Parameter(Mandatory = $true)][int]$Number,
    [Parameter(Mandatory = $true)][string]$Commit,
    [int]$Keep = 5
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

# Only releases tagged windows-<number> are ever touched.
function Get-Build {
    $all = gh release list --limit 1000 --json 'tagName,isDraft' | ConvertFrom-Json
    foreach ($release in $all) {
        if ($release.tagName -cmatch '^windows-([0-9]+)$') {
            [pscustomobject]@{ Tag = $release.tagName; Number = [int]$Matches[1]; Draft = $release.isDraft }
        }
    }
}

$tag = "windows-$Number"
$builds = @(Get-Build)
$same = @($builds | Where-Object { $_.Number -eq $Number })
if (@($same | Where-Object { -not $_.Draft }).Count -gt 0) {
    Write-Host "$tag is published already; nothing to do."
    return
}
# A draft left by an earlier try of this run.
if ($same.Count -gt 0) { gh release delete $tag --yes }

gh release create $tag $Zip --draft --target $Commit --title "Windows build $Number" --notes-file $Notes
# An older run that is repeated must not take the place of a newer build.
$newer = @($builds | Where-Object { -not $_.Draft -and $_.Number -gt $Number })
$latest = if ($newer.Count -eq 0) { 'true' } else { 'false' }
gh release edit $tag --draft=false "--latest=$latest"

$builds = @(Get-Build)
$old = @($builds | Where-Object { -not $_.Draft } | Sort-Object Number -Descending | Select-Object -Skip $Keep)
foreach ($build in $old) { gh release delete $build.Tag --cleanup-tag --yes }
# Drafts of earlier runs that failed half way; they have no tag.
foreach ($build in @($builds | Where-Object { $_.Draft -and $_.Number -lt $Number })) {
    gh release delete $build.Tag --yes
}
