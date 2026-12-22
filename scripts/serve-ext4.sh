#!/bin/sh
# Opt-in Linux profile for an existing, private local store.
set -eu
if [ "$#" -lt 2 ] || [ "$#" -gt 4 ]; then
    echo "Usage: sh serve-ext4.sh SERVER STORE [NATIVE_PORT [HTTP_PORT]]" >&2
    exit 2
fi
server=$1
store=$(realpath -e -- "$2")
shift 2
if [ ! -d "$store" ] || [ "$(findmnt -rn -o FSTYPE --target "$store")" != ext4 ]; then
    echo "The Linux ext4 profile requires an existing store directory on ext4." >&2
    exit 1
fi
umask 077
unset DATABASE_URL PULSE_PASSWORD
exec "$server" serve "$store" "$@"
