#!/usr/bin/env bash
# Checks an upgrade from a package that ran Android in a VM to one that runs its kernel as a
# program of the computer:
#
#   check-linux-package-upgrade.sh deb|rpm <released package> <new package>
#   check-linux-package-upgrade.sh files     writes every place only the VM's package installed
#
#   - everything the old package installed for its VM goes: its programs and kernel, the modules
#     loaded at boot, its udev lines and its AppArmor profile, loaded or not
#   - a configuration file the user edited is kept, and the package manager says where
#   - the users' disks of the VM stay as they are
#   - the service reads the configuration the user edited for the old package
#
# It installs and removes packages as root, so it runs on a machine that is thrown away. The .rpm is
# checked in a bare Fedora container, which has no runuser: only the part for a computer that runs
# systemd uses it.
set -euo pipefail

vm_files=(/usr/lib/dsa/bin/crosvm /usr/lib/dsa/bin/passt /usr/lib/dsa/vm /usr/lib/modules-load.d/dsa.conf
    /etc/apparmor.d/dsa-vm)
if [[ "${1:-}" == files ]]; then
    printf '%s\n' "${vm_files[@]}"
    exit 0
fi

die() {
    echo "check-linux-package-upgrade: $*" >&2
    exit 1
}

format="${1:-}"
old="$(readlink -f "${2:-}")"
new="$(readlink -f "${3:-}")"
[[ -f "$old" && -f "$new" ]] || die "name the released package and the new one"
[[ "$(id -u)" == 0 ]] || die "it installs packages, so it runs as root"
package=desktop-subsystem-for-android
profile=/etc/apparmor.d/dsa-vm
config=/etc/dsa/dsa-hostd.json
rules=/usr/lib/udev/rules.d/70-dsa.rules
loaded=/sys/kernel/security/apparmor/profiles

case "$format" in
    deb)
        export DEBIAN_FRONTEND=noninteractive
        saved="$profile.dpkg-bak"
        install_old() { apt-get install -y --allow-downgrades "$old"; }
        # A user who is asked keeps their own configuration.
        upgrade() { apt-get install -y -o Dpkg::Options::=--force-confold "$new" 2>&1; }
        remove() { apt-get purge -y "$package"; }
        ;;
    rpm)
        saved="$profile.rpmsave"
        install_old() { dnf install -y "$old"; }
        # rpm itself, whose messages dnf words in its own way from one version to the next.
        upgrade() { rpm -U "$new" 2>&1; }
        remove() { dnf remove -y "$package"; }
        ;;
    *) die "the format is deb or rpm, not $format" ;;
esac

log="$(mktemp)"
# The configuration as the new package brings it.
if [[ "$format" == deb ]]; then
    fresh="$(dpkg-deb --fsys-tarfile "$new" | tar -xO ".$config" | sha256sum | cut -d' ' -f1)"
else
    fresh="$(rpm -qp --qf '[%{FILENAMES} %{FILEDIGESTS}\n]' "$new" | sed -n "s|^$config ||p")"
fi
[[ "$fresh" =~ ^[0-9a-f]{64}$ ]] || die "the new package brings no $config"
user=dsa-upgrade-test
useradd --create-home "$user"
home="$(getent passwd "$user" | cut -d: -f6)"
disks="$home/.local/share/dsa"
install -d -o "$user" -g "$user" "$home/.local" "$home/.local/share" "$disks"
for disk in data.img data.qcow2; do
    echo "the user's $disk" > "$disks/$disk"
    chown "$user:$user" "$disks/$disk"
done

service_runs() { [[ -d /run/systemd/system ]] && systemctl is-enabled --quiet dsa-hostd.service; }

for edited in no yes; do
    install_old
    for file in "${vm_files[@]}"; do
        [[ -e "$file" ]] || die "the released package has no $file, so its going would show nothing"
    done
    grep -q 'KERNEL=="kvm"' "$rules" || die "the released package has no udev line for the VM"
    if [[ "$edited" == yes ]]; then
        echo "# the user's own line" >> "$profile"
        sed -i 's/"doze_delay_secs": 30/"doze_delay_secs": 90/' "$config"
        grep -q '"doze_delay_secs": 90' "$config" || die "the released configuration changed its form"
    fi

    upgrade | tee "$log"

    for file in "${vm_files[@]}"; do
        [[ ! -e "$file" ]] || die "$file is still there after the upgrade (edited: $edited): $(ls -ld "$file")"
    done
    if grep -E 'kvm|vhost' "$rules"; then die "the udev rules still have the VM's lines"; fi
    if [[ -r "$loaded" ]] && grep -E '^dsa-(crosvm|passt) ' "$loaded"; then
        die "a profile of the VM's is still loaded"
    fi
    if [[ "$edited" == yes ]]; then
        grep -Fxq "# the user's own line" "$saved" || die "the profile the user edited is not kept"
        grep -Fq "$(basename "$saved")" "$log" || die "nobody said that the edited profile is kept"
        grep -q '"doze_delay_secs": 90' "$config" || die "the configuration the user edited is lost"
    else
        left="$(shopt -s globstar nullglob; echo /etc/apparmor.d/**/dsa-vm*)"
        [[ -z "$left" ]] || die "an unedited profile left something behind: $left"
        [[ "$(sha256sum "$config" | cut -d' ' -f1)" == "$fresh" ]] || die "an unedited configuration is still the old one"
    fi

    # The service starts with either configuration, and answers a user who has the VM's disks.
    if service_runs; then
        systemctl is-active --quiet dsa-hostd.service || {
            journalctl -u dsa-hostd.service --no-pager | tail -50
            die "the service does not run after the upgrade (edited: $edited)"
        }
        runuser -u "$user" -- dsa status --no-start
    fi
    for disk in data.img data.qcow2; do
        [[ "$(cat "$disks/$disk")" == "the user's $disk" ]] || die "the user's $disk is not as it was"
    done

    remove
    # What rpm saved for the user stays after a removal; dpkg's goes with a purge.
    rm -f "$saved" "$config.rpmsave" "$config.rpmnew"
done
userdel --remove "$user"
echo "an upgrade of the .$format takes the VM away and keeps what is the user's"
