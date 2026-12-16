$ErrorActionPreference = "Stop"

$duckdbDir = Join-Path $env:RUNNER_TEMP "duckdb-v2.0.1"
if (-not (Test-Path (Join-Path $duckdbDir "duckdb.dll"))) {
  $archive = Join-Path $env:RUNNER_TEMP "duckdb-v2.0.1-windows-amd64.tar.gz"
  curl.exe --fail --silent --show-error --location --retry 3 --output $archive `
    "https://install.duckdb.org/v2.0.1/duckdb-shared-libs-windows-amd64.tar.gz"
  if ($LASTEXITCODE -ne 0) {
    throw "Could not download the DuckDB shared library archive"
  }
  $expected = "d51f23831423b82418ee1d5bae324484f9fbe4a2c2424fa5b6be3392453c62ce"
  $actual = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash.ToLowerInvariant()
  if ($actual -ne $expected) {
    throw "DuckDB archive checksum mismatch: $actual"
  }
  New-Item -ItemType Directory -Force -Path $duckdbDir | Out-Null
  tar.exe -xzf $archive -C $duckdbDir
  if ($LASTEXITCODE -ne 0) {
    throw "Could not extract the DuckDB shared library archive"
  }
}

Add-Content -Path $env:GITHUB_ENV -Value "DUCKDB_LIB_DIR=$duckdbDir"
Add-Content -Path $env:GITHUB_ENV -Value "DUCKDB_NO_PKG_CONFIG=1"
