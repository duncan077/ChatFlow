#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

# Invoked over SSH after the publisher verifies the uploaded archive.
mode=${1:?stage or activate}
digest=${2:?SHA-256}
archive=${3:?archive}
[[ $mode == stage || $mode == activate ]]
[[ $digest =~ ^[a-f0-9]{64}$ ]]
root="$HOME/apps/privatechat"
[[ $archive == "$root/incoming/$digest.tar.gz" ]]
[[ $(uname -s) == Linux && $(uname -m) == aarch64 ]] || { echo "Linux ARM64 requerido." >&2; exit 1; }
mkdir -p "$root"/{releases,cache,logs}
exec 9>"$root/deploy.lock"
flock -n 9 || { echo "Ya hay otro despliegue." >&2; exit 1; }
printf '%s  %s\n' "$digest" "$archive" | sha256sum -c --status
release="$root/releases/$digest"
scratch=$(mktemp -d "$root/incoming/build.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
if [[ ! -d $release ]]; then
    mkdir "$scratch/src" "$scratch/release"
    tar --no-same-owner --no-same-permissions -xzf "$archive" -C "$scratch/src"
    export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$root/cache/target"
    cd "$scratch/src"
    # Run cargo on the host so both Rust and the bundled C++ worker match its libc.
    command -v cargo c++ python3 >/dev/null
    python3 -m pip --version >/dev/null
    export PYTHON=python3
    cargo build -j "${PRIVATECHAT_BUILD_JOBS:-2}" --locked --release -p privatechat-server 2>&1 | tee "$root/logs/build-$digest.log"
    install -m 0755 "$CARGO_TARGET_DIR/release/privatechat-server" "$scratch/release/privatechat-server"
    install -m 0644 LICENSE "$scratch/release/LICENSE"
    cp -R harmony/entry/src/main/resources/rawfile "$scratch/release/mobile"
    cd "$scratch/release"
    test -s mobile/index.html && test -s mobile/mobile.js && test -s mobile/rnnoise.wasm
    PRIVATECHAT_MEDIA_IP=127.0.0.1 PRIVATECHAT_MEDIA_PORT="${PRIVATECHAT_PROBE_MEDIA_PORT:-17811}" ./privatechat-server --check-media
    sha256sum privatechat-server LICENSE mobile/* > SHA256SUMS
    mv -T "$scratch/release" "$release"
fi
(cd "$release" && sha256sum -c --status SHA256SUMS)
echo "Versión preparada: $digest"
[[ $mode == activate ]] || exit 0

envfile="$root/server.env"
[[ -s $envfile && -O $envfile ]] || { echo "Configurá $envfile para esta cuenta." >&2; exit 1; }
[[ $(stat -c %a "$envfile") == 600 ]] || { echo "server.env requiere permisos 600." >&2; exit 1; }
services="$HOME/.config/systemd/user"
mkdir -p "$services"
unit=privatechat-rust.service
bind=$(sed -n 's/^PRIVATECHAT_BIND=//p' "$envfile")
[[ $bind =~ ^127\.0\.0\.1:[1-9][0-9]{0,4}$ ]] || { echo "Configurá PRIVATECHAT_BIND=127.0.0.1:puerto." >&2; exit 1; }
# Start on a kernel-assigned loopback port before touching the current service.
# systemd loads the database credentials without expanding them as shell code.
probe="privatechat-probe-${digest:0:12}-$$.service"
stop_probe() { systemctl --user stop "$probe" >/dev/null 2>&1 || true; }
trap 'stop_probe; rm -rf -- "$scratch"' EXIT
systemd-run --user --quiet --collect --unit="$probe" -p "EnvironmentFile=$envfile" \
    /usr/bin/env PRIVATECHAT_BIND=127.0.0.1:0 "$release/privatechat-server"
ready=false
for ((attempt=0; attempt<45; attempt++)); do
    pid=$(systemctl --user show -p MainPID --value "$probe") || break
    if [[ $pid =~ ^[1-9][0-9]*$ ]]; then
        addr=$(ss -Hlnpt | awk -v p="$pid" '$4 ~ /^127\.0\.0\.1:/ && index($0,"pid=" p ","){print $4}')
        if [[ $addr =~ ^127\.0\.0\.1:[0-9]+$ && $(curl --noproxy '*' -fsS --max-time 2 "http://$addr/health") == ok ]] &&
           curl --noproxy '*' -fsS --max-time 2 "http://$addr/app/mobile.js" -o /dev/null; then ready=true; break; fi
    fi
    sleep 1
done
[[ $ready == true ]] || { echo "Falló la prueba en loopback. Revisá journalctl --user -u $probe." >&2; exit 1; }
stop_probe
trap 'rm -rf -- "$scratch"' EXIT
cat > "$scratch/$unit" <<'UNIT'
[Unit]
Description=PrivateChat Rust (mediasoup)
[Service]
Type=simple
WorkingDirectory=%h/apps/privatechat/current
EnvironmentFile=%h/apps/privatechat/server.env
ExecStartPre=%h/apps/privatechat/current/privatechat-server --check-media
ExecStart=%h/apps/privatechat/current/privatechat-server
Restart=on-failure
RestartSec=3
UMask=0077
NoNewPrivileges=yes
[Install]
WantedBy=default.target
UNIT
if [[ -e $services/$unit ]] && ! cmp -s "$scratch/$unit" "$services/$unit"; then
    echo "Ya existe una unidad $unit diferente. Revisá su configuración." >&2; exit 1
fi
install -m 0644 "$scratch/$unit" "$services/$unit"
systemctl --user daemon-reload
current="$root/current"
previous=""
if [[ -L $current ]]; then
    previous=$(readlink -f "$current")
    [[ $previous == "$root/releases/"* && -x $previous/privatechat-server ]]
elif [[ -e $current ]]; then
    echo "current debe ser un enlace a una versión." >&2; exit 1
fi
select_release() {
    ln -s -- "$1" "$scratch/current.next"
    mv -Tf "$scratch/current.next" "$current"
}
check_live() {
    local expected=$1
    for ((attempt=0; attempt<30; attempt++)); do
        pid=$(systemctl --user show -p MainPID --value "$unit") || return 1
        if [[ $pid =~ ^[1-9][0-9]*$ && $(readlink "/proc/$pid/exe") == "$expected/privatechat-server" ]]; then
            # Verify that the responding port actually belongs to this process.
            if ss -Hlnpt | awk -v p="$pid" -v a="$bind" '$4==a && index($0,"pid=" p ","){matchpid=1} END{exit !matchpid}' &&
               [[ $(curl --noproxy '*' -fsS --max-time 2 "http://$bind/health") == ok ]] &&
               curl --noproxy '*' -fsS --max-time 2 "http://$bind/app/" -o /dev/null; then return 0; fi
        fi
        sleep 1
    done
    return 1
}
if [[ $previous == "$release" ]] && check_live "$release"; then
    systemctl --user enable "$unit"
    echo "Esta versión ya está activa."; exit 0
fi
rollback() {
    local status=$?
    trap - EXIT HUP INT TERM
    set +e
    systemctl --user stop "$unit"
    if [[ -n $previous ]]; then
        rm -f -- "$scratch/current.next"
        select_release "$previous" && systemctl --user start "$unit" && check_live "$previous" || echo "Revisá la recuperación de $unit." >&2
    elif [[ -L $current ]]; then
        unlink "$current"
    fi
    rm -rf -- "$scratch"
    exit "$status"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM
select_release "$release"
systemctl --user restart "$unit"
check_live "$release"
systemctl --user enable "$unit"
trap 'rm -rf -- "$scratch"' EXIT
trap - HUP INT TERM
echo "PrivateChat activo y verificado: $digest"
