#!/usr/bin/env bash
# Checks that every test the reference names exists.
#
# A test is named as a backticked snake_case name in a `*Test:*` paragraph of a chapter of the
# reference, or in a row of the conformance appendix. Each name must be the name of a `fn` under
# `crates/`; the script lists every name that is not, and fails.
#
# The logging tests of `tutti-rt-log` live in the tutti-rt repository, so this check cannot see
# them: the reference marks them with the crate label `tutti-rt-log`, and the names under that
# label (from the label to the next label or the end of the paragraph or row) are skipped.
#
# An optional argument names another `crates` directory to search, for a tree that has tests this one lacks.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
crates=${1:-$root/crates}
book="$root/docs/reference/src"
missing=0
checked=0

# The text of every `*Test` block (one line each) and every row of the conformance table. A block
# starts at a line that begins with `*Test` and ends at the next blank line, so it takes its list.
paragraphs() {
  find "$book" -name '*.md' ! -path '*/appendix/*' | sort | while read -r file; do
    awk -v file="${file#"$root"/}" '
      function flush() { if (block != "") print file ": " block; block = "" }
      /^ *\*Test/ { flush(); block = $0; next }
      /^[ \t]*$/ { flush(); next }
      block != "" { block = block " " $0 }
      END { flush() }' "$file"
  done
  grep -H -E '^\| \[?[RT][0-9]+\b' "$book"/appendix/conformance.md | sed "s|^$root/||"
}

# Drops what stands under the label `tutti-rt-log`, then prints each name, one per line.
names() {
  sed -E 's/\(`tutti-rt-log`\)([^(]|\([^`])*//g' | grep -o -E '`[a-z][a-z0-9]*(_[a-z0-9]+)+`' | tr -d '`'
}

while IFS= read -r line; do
  where=${line%%: *}
  for name in $(printf '%s\n' "$line" | names | sort -u); do
    checked=$((checked + 1))
    if ! grep -r -q -E "fn ${name}\b" "$crates" --include='*.rs'; then
      echo "missing: $name ($where)"
      missing=$((missing + 1))
    fi
  done
done < <(paragraphs)

echo "checked $checked test names, $missing missing"
[ "$missing" -eq 0 ]
