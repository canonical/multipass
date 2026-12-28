#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")"

snap() {
  [[ "$*" == list ]] || return 99
  printf '%s\n' "$SNAP_LIST"
  return "$LIST_STATUS"
}
sudo() {
  printf '%s\n' "$*"
  return "$COMMAND_STATUS"
}
export -f snap sudo
export SNAP_NAME=lxd SNAP_CHANNEL=latest/candidate SNAP_FLAGS=--cohort=+ SNAP_CLASSIC=false
export LIST_STATUS=0 COMMAND_STATUS=0 SNAP_LIST

check() {
  local status=0 output
  output=$(SNAP_OPERATION="$1" bash snap-install.sh) || status=$?
  if [[ "$status" != "$2" || "$output" != "$3" ]]; then
    printf '%s: expected (%s, "%s"), got (%s, "%s")\n' "$1" "$2" "$3" "$status" "$output" >&2
    exit 1
  fi
}

install='snap install lxd --channel=latest/candidate --cohort=+'
refresh='snap refresh lxd --channel=latest/candidate --cohort=+'
SNAP_LIST='lxd-helper  1.0'
check ensure-channel 0 "$install"
SNAP_LIST='lxd  1.0'
check ensure-channel 0 "$refresh"

LIST_STATUS=17
check ensure-channel 17 ''
check install 0 "$install"
COMMAND_STATUS=23
check refresh 23 "$refresh"
