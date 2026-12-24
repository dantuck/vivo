#!/bin/sh
# Frees disk space used by vivo builds. Lists what it would remove and how big
# it is; nothing is deleted without --yes.
#
# Usage: sh scripts/clean.sh [--deep] [--yes]
#   (default)    routine: stale Cargo files (needs cargo-sweep), incremental
#                caches.
#   --deep       routine, plus all of the Cargo target folders.
#   --yes        delete.
#
# Portable POSIX sh.
set -e

cd "$(dirname "$0")/.."

usage() {
  echo "Usage: sh scripts/clean.sh [--deep] [--yes]" >&2
  exit 1
}

DEEP=0
YES=0
PUBLISHED=0
for arg in "$@"; do
  case "$arg" in
    --deep) DEEP=1 ;;
    --yes) YES=1 ;;
    *) usage ;;
  esac
done
[ "$DEEP" = 0 ] || [ "$PUBLISHED" = 0 ] || usage

# Deleting under a running build or dev server breaks it.
if [ "$YES" = 1 ] && pgrep -f '(^|/)(cargo|rustc)( |$)|tauri(\.js)? .*(dev|build)' >/dev/null 2>&1; then
  echo "A build or dev server is running (cargo or tauri). Stop it, then run this again." >&2
  exit 1
fi

TOTAL_KB=0

# Lists each path that exists, and deletes it with --yes.
remove() {
  for path in "$@"; do
    [ -e "$path" ] || continue
    kb=$(du -sk "$path" | awk '{print $1}')
    TOTAL_KB=$((TOTAL_KB + kb))
    echo "$kb $path" | awk '{ kb = $1; sub(/^[0-9]+ /, ""); printf "  %8.1f MB  %s\n", kb / 1024, $0 }'
    if [ "$YES" = 1 ]; then rm -rf "$path"; fi
  done
}

TARGET=target

if [ "$DEEP" = 1 ]; then
  remove "$TARGET"
else
  remove "$TARGET"/*/incremental
fi

if [ "$PUBLISHED" = 0 ] && [ "$DEEP" = 0 ] && [ -d "$TARGET" ]; then
  if command -v cargo-sweep >/dev/null 2>&1; then
    echo "Cargo files unused for 14 days:"
    dry=--dry-run
    [ "$YES" = 0 ] || dry=
    swept=$(cargo sweep $dry --time 14 . 2>&1) || { echo "$swept" >&2; exit 1; }
    echo "$swept"
    # Add what it reports ("Cleaned 1.50 GiB from ...") to the total.
    kb=$(echo "$swept" | awk '{
      for (i = 2; i <= NF; i++) {
        unit = $i == "KiB" ? 1 : $i == "MiB" ? 1024 : $i == "GiB" ? 1048576 : $i == "TiB" ? 1073741824 : 0
        if (unit && $(i + 1) == "from") sum += $(i - 1) * unit
      }
    } END { printf "%d", sum }')
    TOTAL_KB=$((TOTAL_KB + kb))
  else
    echo "Skipped old Cargo files: install with 'cargo install cargo-sweep'."
  fi
fi

echo "$TOTAL_KB" | awk -v yes="$YES" '{ printf "%s %.1f GB\n", (yes ? "Removed" : "Would remove up to"), $1 / 1048576 }'

[ "$YES" = 1 ] || echo "Nothing was deleted. Add --yes to delete."
