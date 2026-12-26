#!/usr/bin/env bash
# Fails if a tracked file names a particular machine: a real home folder, a mount point of somebody's
# disks, or the name of the user who runs this. Made-up paths such as /home/you are fine.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Home folders that are examples, not anybody's.
EXAMPLES='you|me|someone|user|alice|bob|deck|test|tester'
# Not after a letter, a digit or a variable: "$DIR/home/.config" is a folder of ours, not a home folder.
B='(?<![A-Za-z0-9_}$])'
PATTERN="$B/home/(?!($EXAMPLES)([/\"' )\`.,:;]|\$))[A-Za-z0-9_.-]+|$B/Users/(?!($EXAMPLES|Shared)([/\"' )\`.,:;]|\$))[A-Za-z0-9_.-]+|$B/run/media/|$B/mnt/[a-z]|$B/media/[a-z]"
# Made-up answers of the stand-in AI programs, which show a line of /etc/fstab.
SKIP=':!crates/deck-app/tests/fixtures/ai'
found=0
if git grep -n -I -P -e "$PATTERN" -- . ':!Cargo.lock' ':!scripts/check-paths.sh' "$SKIP"; then found=1; fi
name="$(id -un 2>/dev/null || true)"
if [[ ${#name} -ge 4 && "$name" != "root" && "$name" != "runner" ]]; then
  if git grep -n -I -w -F -e "$name" -- . ':!Cargo.lock' ':!scripts/check-paths.sh'; then found=1; fi
fi
if [[ $found -eq 1 ]]; then
  echo "error: the lines above name a particular machine or user. Use a path found at run time, an option, or a made-up example such as /home/you." >&2
  exit 1
fi
echo "No path or name of a particular machine in the tracked files."
