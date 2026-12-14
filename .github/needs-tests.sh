#!/bin/bash
# Prints "true" if the changes from <base> to <head> need building and testing, "false" if
# they are only documentation (*.md) or version bumps (lines `version = "…"` in a
# Cargo.toml or Cargo.lock). Anything else, the workflows included, needs testing.
#   .github/needs-tests.sh <base> <head>
set -euo pipefail
base=$1
head=$2

needs=false
while IFS= read -r file; do
  case "$file" in
    *.md) ;;
    Cargo.lock | Cargo.toml | crates/*/Cargo.toml)
      # Changed lines other than `version = "…"`, ignoring the diff's file headers.
      if git diff -U0 "$base" "$head" -- "$file" | grep -E '^[+-]' | grep -vE '^(\+\+\+|---) ' |
        grep -vqE '^[+-]version = "[^"]*"$'; then
        needs=true
      fi
      ;;
    *) needs=true ;;
  esac
done < <(git diff --name-only "$base" "$head")
echo "$needs"
