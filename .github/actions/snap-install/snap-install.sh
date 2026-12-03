#!/usr/bin/env bash
set -eo pipefail

args=()
if [ -n "$SNAP_CHANNEL" ]; then
  args+=("--channel=$SNAP_CHANNEL")
fi
if [ "$SNAP_CLASSIC" = true ]; then
  args+=(--classic)
fi
if [ -n "$SNAP_FLAGS" ]; then
  read -ra extra <<< "$SNAP_FLAGS"
  args+=("${extra[@]}")
fi

case "$SNAP_OPERATION" in
  install|refresh)
    operation="$SNAP_OPERATION"
    ;;
  ensure-channel)
    # A failed query must fail this attempt, not mean "absent".
    installed=$(LC_ALL=C snap list)
    if awk -v name="$SNAP_NAME" '$1 == name { found=1 } END { exit !found }' <<< "$installed"; then
      operation=refresh
    else
      operation=install
    fi
    ;;
  *)
    printf 'Unknown snap operation: %s\n' "$SNAP_OPERATION" >&2
    exit 2
    ;;
esac
sudo snap "$operation" "$SNAP_NAME" "${args[@]}"
