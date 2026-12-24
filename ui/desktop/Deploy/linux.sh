set -euo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
svc="pulsedb-$db"
app="/opt/$svc"
data="/var/lib/$svc"
unit="/etc/systemd/system/$svc.service"
stop() { echo "PULSE_FAIL $1"; exit 1; }

[[ $EUID == 0 && -d /run/systemd/system ]] || stop platform
for cmd in useradd runuser getent ss base64 sha256sum systemctl curl; do
    command -v "$cmd" >/dev/null || stop tools
done
[[ $(uname -m) == "$arch" ]] || stop architecture
for path in "$unit" "$app" "$data"; do
    [[ ! -e $path && ! -L $path ]] || stop exists
done
[[ $(systemctl show "$svc.service" -p LoadState --value) == not-found ]] || stop exists
if getent passwd "$svc" >/dev/null || getent group "$svc" >/dev/null; then stop exists; fi
for port in "$native" "$http"; do
    listeners=$(ss -H -ltn "sport = :$port") || stop tools
    [[ -z $listeners ]] || stop port
done
echo PULSE_READY
if [[ $apply == 0 ]]; then exit 0; fi

IFS= read -r secret
mkdir "$app"
chmod 755 "$app"
base64 -d > "$app/pulsedb"
echo "$digest  $app/pulsedb" | sha256sum -c --status || stop digest
chmod 755 "$app/pulsedb"
echo PULSE_VERIFIED
useradd --system --user-group --no-create-home --home-dir "$data" --shell /usr/sbin/nologin "$svc"
mkdir "$data"
chown "$svc:$svc" "$data"
cd "$data"
export PULSE_PASSWORD
PULSE_PASSWORD=$(printf '%s' "$secret" | base64 -d)
unset secret
result=$(runuser -u "$svc" -- "$app/pulsedb" init "$data/store" --database "$db") || stop init
unset PULSE_PASSWORD
[[ $result == "Initialized database $db" ]] || stop version
echo PULSE_INITIALIZED
set -C
cat > "$unit" <<UNIT
[Unit]
Description=PulseDB $db
After=local-fs.target

[Service]
Type=simple
User=$svc
Group=$svc
WorkingDirectory=$data
ExecStart=$app/pulsedb serve $data/store $native $http
UMask=0077
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=$data
TimeoutStopSec=90

[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "$unit"
systemctl daemon-reload
systemctl start "$svc.service" || stop service
for ((i=0;i<30;i++)); do
    if curl --noproxy '*' -fsS --max-time 2 "http://127.0.0.1:$http/health" >/dev/null && systemctl is-active --quiet "$svc.service"; then
        systemctl enable "$svc.service" || stop enable
        systemctl is-enabled --quiet "$svc.service" || stop enable
        echo PULSE_HEALTHY
        exit 0
    fi
    sleep 1
done
systemctl stop "$svc.service"
stop health
