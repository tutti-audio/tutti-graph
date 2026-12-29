#!/usr/bin/env bash
# Checks that the crates node authors use build no reader of a published cell that the graph does
# not know of (R17).
#
# A reader built with `Publisher::reader` names no cell, so the graph frees none of the cell's old
# values: a node builds every reader through `PrepareContext::reader`, or through
# `PublishedValueReader::new` or `Setting::reader`, which call it. The script lists every line that
# calls `.reader()` or `Publisher::reader(`, doc examples among them, and fails. It reads text, not
# types, so each call that is no node's reader of a published cell is listed below.
#
# It searches the crates a node is written with: `tutti-graph-node`, `-controls`, `-transport` and
# `-idle`. The others (`tutti-graph`, `-spec`, `-plan`, `-render`, `-memory` and `-pool`) run nodes:
# they are where the cells a node names are kept and freed, and hold no node's reader.
#
# An optional argument names another directory to search in place of `crates/`, with the crates
# under the same names.
set -u

root=$(cd "$(dirname "$0")/.." && pwd)
searched=${1:-"$root/crates"}
crates=(tutti-graph-node tutti-graph-controls tutti-graph-transport tutti-graph-idle)

# `file: line`, one allowed call to each entry: the file as it is named under the searched
# directory, and the line without its indentation.
allowed=(
  # `PrepareContext::reader` itself, which names the cell on the line before.
  'tutti-graph-node/src/context.rs: publisher.reader()'
  # The reader of a running gauge's own seqlock cell, which is no `arc_lend` publisher.
  'tutti-graph-node/src/running.rs: cell: cell.reader(),'
  # The reader of a host's transport, a seqlock cell, which is no `arc_lend` publisher.
  'tutti-graph-transport/src/transport_source.rs: snapshots: self.snapshots.reader(),'
  # The writer's side of a host's list of notifiers, which is no node's: a new list frees the old.
  'tutti-graph-transport/src/transport_source.rs: let notifier_reader = notifiers.reader();'
)

checked=0
failed=0
for crate in "${crates[@]}"; do
  files=$(find "$searched/$crate/src" -name '*.rs' | sort)
  # A search of no file has checked nothing.
  if [ -z "$files" ]; then
    echo "no source file found under $searched/$crate/src"
    exit 1
  fi
  while read -r file; do
    checked=$((checked + 1))
    name=${file#"$searched"/}
    while IFS= read -r line; do
      [ -z "$line" ] && continue
      text=$(printf '%s\n' "${line#*:}" | sed -E 's/^[[:space:]]+//')
      for entry in "${allowed[@]}"; do
        [ "$entry" = "$name: $text" ] && continue 2
      done
      echo "a reader that names no cell: $name:${line%%:*}: $text"
      failed=1
    done <<<"$(grep -n -E '\.reader\(\)|\bPublisher(::<.*>)?::reader\(' "$file")"
  done <<<"$files"
done

echo "checked $checked source files for a reader that names no cell"
[ "$failed" -eq 0 ]
