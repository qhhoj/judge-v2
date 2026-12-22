# Judge host guide

A judge host runs `qhhoj-judge`: it grades submissions in [isolate](https://github.com/ioi/isolate) and connects out
to the site's bridge through a WireGuard tunnel. Nothing connects in, except your SSH.

Every command runs as `root` on the judge host. `packaging/check-host.sh` checks most of this guide.

**You need** a dedicated Ubuntu 24.04 x86-64 machine with 4 physical cores, 8 GB RAM and 40 GB of local disk. Nothing
else may run on it: the judge tunes the kernel, and the firewall drops all other outgoing traffic. A VM works when its
vCPUs are not overcommitted.

| Setting | Value |
| --- | --- |
| Tunnel | `10.77.0.0/24`: the site is `10.77.0.1`, the first judge `10.77.0.2`, the next `10.77.0.3` |
| Bridge | `bridge.qhhoj.internal:9990` (gRPC over TLS) |
| Problem data | NFS `10.77.0.1:/srv/qhhoj/problem-data`, read-only, at the same path |

| You send to the site admin | They send back |
| --- | --- |
| The host's public IPv4 address and its WireGuard **public** key | The site's public IP and WireGuard public key, and `bridge-ca.pem` |
| The output of `selftest` and `check-host.sh` | The judge's name and key. The key is a secret: use a private channel |

## New host

### Release

```sh
VER=<version>                                     # for example 2.8.0
cd /tmp && gh release download v$VER -R qhhoj/judge-v2
gh attestation verify qhhoj-judge-$VER.tar.gz -R qhhoj/judge-v2 \
  --cert-identity "https://github.com/qhhoj/judge-v2/.github/workflows/ci.yml@refs/tags/v$VER"   # stop if this fails
sha256sum -c qhhoj-judge-$VER.tar.gz.sha256
install -d -m 0755 /opt/qhhoj-judge/releases
tar -xzf qhhoj-judge-$VER.tar.gz -C /opt/qhhoj-judge/releases/
mv /opt/qhhoj-judge/releases/qhhoj-judge-$VER /opt/qhhoj-judge/releases/$VER
(cd /opt/qhhoj-judge/releases/$VER && sha256sum -c SHA256SUMS)
ln -sfn releases/$VER /opt/qhhoj-judge/current
```

### Kernel

Swap, SMT and frequency scaling change CPU times, so they are off. The judge refuses to start while
`kernel.core_pattern` is a pipe, because a crash in a box would then start a program outside it.

```sh
apt update && apt full-upgrade -y
apt install -y unattended-upgrades chrony linux-tools-common "linux-tools-$(uname -r)"
swapoff -a && sed -i '/\sswap\s/s/^/#/' /etc/fstab
echo off > /sys/devices/system/cpu/smt/control    # skip when the file says notsupported
sed -i 's/^GRUB_CMDLINE_LINUX="\(.*\)"/GRUB_CMDLINE_LINUX="\1 nosmt"/' /etc/default/grub && update-grub

cat > /etc/sysctl.d/90-qhhoj-judge.conf <<'EOT'
kernel.randomize_va_space = 2
kernel.apparmor_restrict_unprivileged_userns = 1
kernel.core_pattern = core
EOT

cat > /etc/systemd/system/qhhoj-judge-tuning.service <<'EOT'
[Unit]
Description=Judge host CPU and memory tuning (THP off, performance governor, boost off)
Before=qhhoj-judge.service isolate.service
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/sh -c 'echo never > /sys/kernel/mm/transparent_hugepage/enabled; echo never > /sys/kernel/mm/transparent_hugepage/defrag; echo 0 > /sys/kernel/mm/transparent_hugepage/khugepaged/defrag'
# Many VMs have no governor to set, so this line may fail.
ExecStart=-/usr/bin/cpupower frequency-set -g performance
ExecStart=/bin/sh -c 'if [ -w /sys/devices/system/cpu/cpufreq/boost ]; then echo 0 > /sys/devices/system/cpu/cpufreq/boost; fi; if [ -w /sys/devices/system/cpu/intel_pstate/no_turbo ]; then echo 1 > /sys/devices/system/cpu/intel_pstate/no_turbo; fi'
[Install]
WantedBy=multi-user.target
EOT
sysctl --system && systemctl daemon-reload && systemctl enable qhhoj-judge-tuning.service
reboot
```

After the reboot, `cat /sys/devices/system/cpu/smt/control` says `off` or `notsupported`, `swapon --show` prints
nothing, and `/sys/fs/cgroup/cgroup.controllers` exists.

### isolate

The patch makes the box refuse `add_key` and `request_key`. The judge probes this at start and refuses to run without it.

```sh
apt install -y build-essential libcap-dev libseccomp-dev libsystemd-dev pkg-config git
git clone https://github.com/ioi/isolate /usr/local/src/isolate && cd /usr/local/src/isolate
git checkout --detach 19ec4bd3fac386ae4cb95a7d43d8188710154661   # tag v2.6
git apply /opt/qhhoj-judge/current/packaging/isolate-2.6-keys.patch
make isolate isolate-cg-keeper && make install
cp systemd/isolate.service systemd/isolate.slice /etc/systemd/system/
useradd --system isolate
usermod --add-subuids 200000-265535 --add-subgids 200000-265535 isolate
systemctl daemon-reload && systemctl enable --now isolate.service
isolate --cg -b 0 --init && isolate --cg -b 0 --cleanup
isolate-check-environment    # it complains about address-space randomisation, which must stay on; fix everything else
```

Keep `box_root = /var/local/lib/isolate` (a local disk, never NFS) and `cg_root = auto:/run/isolate/cgroup` in
`/usr/local/etc/isolate`.

To rebuild isolate later, run `make isolate` and install only the binary (`install -m 4755 isolate /usr/local/bin/isolate`).
`make install` overwrites `/usr/local/etc/isolate` and its pinning lines.

### Languages

```sh
apt install -y gcc g++ clang fp-compiler python3 pypy3 default-jdk-headless ruby gdc lua5.4 gnat binutils unzip
curl -fsSL -o /tmp/kotlinc.zip https://github.com/JetBrains/kotlin/releases/download/v2.1.21/kotlin-compiler-2.1.21.zip
echo "1ba08a8b45da99339a0601134cc037b54cf85e9bc0edbe76dcbd27c2d684a977  /tmp/kotlinc.zip" | sha256sum -c
rm -rf /usr/local/lib/kotlinc && unzip -q /tmp/kotlinc.zip -d /usr/local/lib
```

### Tunnel

```sh
apt install -y wireguard
(umask 077; wg genkey | tee /etc/wireguard/privatekey | wg pubkey > /etc/wireguard/publickey)
```

Write `/etc/wireguard/wg0.conf` with mode 600. The firewall accepts only what the judge starts, so `PersistentKeepalive` must keep
the tunnel open from this side.

```ini
[Interface]
Address = 10.77.0.2/24
PrivateKey = <contents of /etc/wireguard/privatekey>

[Peer]
PublicKey = <the site's public key>
Endpoint = <the site's public IP>:51820
AllowedIPs = 10.77.0.1/32
PersistentKeepalive = 25
```

```sh
systemctl enable --now wg-quick@wg0
echo "10.77.0.1 bridge.qhhoj.internal" >> /etc/hosts
wg show                      # "latest handshake" appears within seconds
```

### Problem data

`actimeo=1` is required: the judge waits at most 10 s for a new version of a problem's data to appear.

```sh
apt install -y nfs-common
install -d -m 0755 /srv/qhhoj/problem-data
echo "10.77.0.1:/srv/qhhoj/problem-data /srv/qhhoj/problem-data nfs4 ro,nosuid,nodev,noexec,hard,vers=4.2,actimeo=1,_netdev,x-systemd.requires=wg-quick@wg0.service 0 0" >> /etc/fstab
systemctl daemon-reload && mount -a
touch /srv/qhhoj/problem-data/x    # must fail: Read-only file system
```

### Judge

```sh
useradd --system --no-create-home --shell /usr/sbin/nologin qhhoj-judge
install -d -m 0755 /etc/qhhoj-judge
install -m 0644 bridge-ca.pem /etc/qhhoj-judge/bridge-ca.pem
install -m 0644 /opt/qhhoj-judge/current/packaging/config.example.toml /etc/qhhoj-judge/config.toml
cp /opt/qhhoj-judge/current/packaging/qhhoj-judge.service /etc/systemd/system/
systemctl daemon-reload      # do not start it yet
```

In `/etc/qhhoj-judge/config.toml` set `bridge_url = "https://bridge.qhhoj.internal:9990"` and `name`. Leave `slots` and
`cores` unset: the judge then uses one slot per physical core and keeps core 0 for itself.

### CPU pinning by cpuset

A program can undo `taskset` and slow another slot down. It cannot undo a cpuset, so the judge refuses to start until
every box has a `box<id>.cpus` line for its core. Run this again when `cores`, `slots`, `box_base` or the CPU change.

```sh
grep -w cpuset "$(cat /run/isolate/cgroup)/cgroup.subtree_control"   # must print a line; without it every run fails
sed -i '/^box[0-9]*\.cpus/d' /usr/local/etc/isolate
/opt/qhhoj-judge/current/qhhoj-judge isolate-cpus --config /etc/qhhoj-judge/config.toml >> /usr/local/etc/isolate
```

### Disk quota on the box root

A run is limited per file, not in total, so it could fill the disk. The box root therefore gets a filesystem of its own,
with user quotas that `disk_quota` in the judge config uses. Size it at 2 × slots × (256 MiB + 3 × the largest test
file) + 1 GiB. The judge refuses to start when nothing bounds the box root.

```sh
apt install -y quota
fallocate -l 10G /var/local/isolate-box.img
mkfs.ext4 -q -O quota -E quotatype=usrquota /var/local/isolate-box.img
echo "/var/local/isolate-box.img /var/local/lib/isolate ext4 loop,nodev,nosuid,usrquota 0 2" >> /etc/fstab
systemctl daemon-reload && mount /var/local/lib/isolate
quotaon -pu /var/local/lib/isolate                   # user quota ... is on
```

`headroom_kib` must be at least 131072 and `headroom_inodes` at least 256. isolate keeps a box's last limits on the
filesystem: after you remove `disk_quota`, create the image again.

### Firewall

Keep a second SSH session open. If you lock yourself out, run `nft flush ruleset` there.

```sh
apt install -y nftables
cp /opt/qhhoj-judge/current/packaging/nftables-judge.conf /etc/nftables.conf
```

Set the `define` lines at the top of `/etc/nftables.conf`: `SITE_PUBLIC` (the site's public IP), `WG_PORT` 51820,
`BRIDGE` 10.77.0.1, `BRIDGE_PORT` 9990, `ADMIN_NET` (the range you SSH from) and `RESOLVER` (the upstream DNS server;
see `resolvectl status`).

```sh
nft -c -f /etc/nftables.conf && nft -f /etc/nftables.conf && systemctl enable nftables
```

Open a new SSH connection to prove that you can still get in.

### Check and connect

```sh
sudo -u qhhoj-judge /opt/qhhoj-judge/current/qhhoj-judge selftest --config /etc/qhhoj-judge/config.toml   # ends in ok
install -m 0400 -o root -g root /dev/stdin /etc/qhhoj-judge/key     # paste the key, Enter, Ctrl-D
bash /opt/qhhoj-judge/current/packaging/check-host.sh --bridge bridge.qhhoj.internal:9990                  # every line ok
systemctl enable --now qhhoj-judge
journalctl -u qhhoj-judge -n 50 --no-pager   # bridge session started, boxes pinned by cpuset, every box has a disk quota
```

`selftest` grades every row of `tests/programs/manifest.toml`. A `MISMATCH` row is a verdict that differs on this host,
usually because a package is missing. It uses spare boxes and a core that no slot owns, so it can run on a live judge.

## Operate

- **Logs:** `journalctl -u qhhoj-judge -f`. **Metrics:** `curl -s 127.0.0.1:9464/metrics`.
- **Update:** unpack the new release as in [Release](#release), but do not move `current` yet. Run its `check-config` and
  `selftest` as `qhhoj-judge`. Then `ln -sfn releases/$VER /opt/qhhoj-judge/current && systemctl restart qhhoj-judge`.
  A restart lets running submissions finish (120 s at most). Do not do it during a contest.
- **Roll back:** point `current` at the previous release and restart.
- **New key:** the site admin rotates it, which disconnects the judge. Replace `/etc/qhhoj-judge/key` and restart.
- **Kernel updates** need a reboot. The tunnel, the mount, isolate and the judge come back on their own.

| Symptom | Check |
| --- | --- |
| `wg show` has no handshake | `SITE_PUBLIC` and `WG_PORT` in the firewall; the site has your key and IP; `PersistentKeepalive` |
| The mount hangs | The handshake first (the firewall drops `ping`), then the site's export for this judge |
| `verify error` on TLS | `bridge-ca.pem`, and the `/etc/hosts` line |
| `Judge key check failed`, or no session | `name`, and the key file: only the key, mode 0400, owned by root |
| Every submission is an internal error | `NoNewPrivileges` in the unit must be off, isolate setuid root, `isolate.service` running |
| One language always fails | `selftest` names it; its compiler or runtime is missing |
| `isolate config pins box …`, `no cpuset controller` | [CPU pinning by cpuset](#cpu-pinning-by-cpuset) |

## Container image

`ghcr.io/qhhoj/judge-v2` (`:main`, `:vX.Y.Z`) holds the binary, isolate and the language runtimes, for a throwaway judge.
The kernel settings, firewall and tunnel stay on the host. It must be rootful: rootless podman cannot give isolate a
usable `/dev`.

```sh
podman run --rm --cgroupns=private --systemd=always --cap-add=SYS_ADMIN --cap-add=NET_ADMIN \
  -v /etc/qhhoj-judge:/etc/qhhoj-judge:ro -v /srv/qhhoj/problem-data:/srv/qhhoj/problem-data:ro \
  -v qhhoj-isolate:/var/local/lib/isolate ghcr.io/qhhoj/judge-v2:main qhhoj-judge selftest
```

Without a command it starts the judge with `/etc/qhhoj-judge/config.toml`. Set an absolute `key_file` there, and mount an
isolate config with the `box<id>.cpus` lines over `/usr/local/etc/isolate`.

## On the site host

- WireGuard: one `[Peer]` per judge with its public key and `AllowedIPs = 10.77.0.2/32`; allow UDP 51820 from its public IP.
- `/etc/exports`: `/srv/qhhoj/problem-data 10.77.0.2(ro,all_squash,anonuid=987,anongid=987,no_subtree_check,sec=sys)`, then
  `exportfs -ra`. Allow TCP 2049 and 9990 on `wg0` only.
- The bridge's certificate for `bridge.qhhoj.internal` is signed by the judge CA. The CA's private key stays offline.
