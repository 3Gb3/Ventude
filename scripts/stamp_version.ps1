# Carimba a versão do build da main e imprime (o Release passa ao cargo em VENTUDE_VERSION).
#   pwsh scripts/stamp_version.ps1
# A base vem do workspace em Rust (rust/Cargo.toml, ex.: 3.0.0-alpha.1 -> 3.0.0). O primeiro build
# de uma linha X.Y publica exatamente a base; os seguintes sobem só o último número, olhando as
# tags vX.Y.* que já existem (3.0.0, 3.0.1, 3.0.2...).
$root = Split-Path -Parent $PSScriptRoot
$cargo = Get-Content (Join-Path $root "rust\Cargo.toml") -Raw
$section = [regex]::Match($cargo, '(?ms)^\[workspace\.package\](.*?)(^\[|\z)').Groups[1].Value
$raw = [regex]::Match($section, '(?m)^\s*version\s*=\s*"([^"]+)"').Groups[1].Value
if (-not $raw) { throw "Não achei a versão em rust/Cargo.toml ([workspace.package])" }
$nums = [regex]::Matches(($raw -split '-', 2)[0], '\d+') | ForEach-Object { [int]$_.Value }
while ($nums.Count -lt 3) { $nums += 0 }
$major, $minor, $patch = $nums[0], $nums[1], $nums[2]
$tags = @(git -C $root tag --list "v$major.$minor.*" 2>$null)
$used = foreach ($t in $tags) { if ($t -match "^v$major\.$minor\.(\d+)$") { [int]$Matches[1] } }
# $used pode ser 0 (só existe a X.Y.0), que o PowerShell trata como falso: por isso o $null
if ($null -ne $used) { $patch = [Math]::Max(($used | Measure-Object -Maximum).Maximum + 1, $patch) }
Write-Output "$major.$minor.$patch"
