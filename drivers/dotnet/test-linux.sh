#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || ! -x "$1" || ! -f "$1" ]]; then
    echo "Usage: bash test-linux.sh /path/to/pulsedb" >&2
    exit 2
fi
server=$(realpath "$1")
cd "$(dirname "$0")"
unset DATABASE_URL
mkdir -p artifacts
# Isolate local preview versions from any previously installed packages.
export NUGET_PACKAGES
NUGET_PACKAGES=$(mktemp -d)
trap 'rm -rf -- "$NUGET_PACKAGES"' EXIT
for package in PulseDB.Client PulseDB.Data PulseDB.EntityFrameworkCore; do
    dotnet pack "$package" -c Release -o artifacts
done
for suite in Tests EfTests; do
    dotnet run -c Release --project "$suite" -- "$server"
done
