#!/usr/bin/env bash
# Runs a program as the user who calls this, on a host that shows one render node: a file that
# stands for it, which the host's kernel maps as it maps a device's memory. The runners have no
# GPU. Nothing of it is seen outside: the program has mounts of its own. The CI's cargo runs its
# test through it.
#
#   with-node.sh <program> [arguments]
#
# DSX_NODE names the node, renderD129 without it.
set -euo pipefail
# The runner's sudo keeps no environment, so what the test needs is said again.
exec sudo unshare --mount --propagation private bash -c '
  set -eu
  user=$1 group=$2 image=$3 kernel=$4 node=/dev/dri/$5
  shift 5
  mkdir -p /dev/dri
  mount -t tmpfs -o mode=0755 tmpfs /dev/dri
  install -o "$user" -g "$group" -m 0600 /dev/null "$node"
  exec setpriv --reuid="$user" --regid="$group" --init-groups --inh-caps=-all \
    env DSX_TEST_NODE="$node" DSX_TEST_KERNEL_IMAGE="$image" \
    DSX_TEST_PROCESS_KERNEL="$kernel" "$@"
' with-node "$(id -u)" "$(id -g)" "$DSX_TEST_KERNEL_IMAGE" "$DSX_TEST_PROCESS_KERNEL" \
  "${DSX_NODE:-renderD129}" "$@"
