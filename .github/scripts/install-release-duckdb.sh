#!/usr/bin/env bash
set -euo pipefail

duckdb_dir="$RUNNER_TEMP/duckdb-v2.0.1"
if [[ ! -f "$duckdb_dir/libduckdb.dylib" ]]; then
  archive="$RUNNER_TEMP/duckdb-v2.0.1.tar.gz"
  curl --fail --silent --show-error --location --retry 3 --output "$archive" \
    https://install.duckdb.org/v2.0.1/duckdb-shared-libs-osx-universal.tar.gz
  echo "9a4be5a2a31ad5bb8c92bf37f18d59b9c10a79b392d7848cabd6eb2e05837449  $archive" | shasum -a 256 --check
  mkdir -p "$duckdb_dir"
  tar -xzf "$archive" -C "$duckdb_dir"
fi

printf '%s\n' "DUCKDB_LIB_DIR=$duckdb_dir" "DUCKDB_NO_PKG_CONFIG=1" >> "$GITHUB_ENV"
