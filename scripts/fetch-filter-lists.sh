#!/usr/bin/env bash
# Download EasyList and EasyPrivacy into ./filter-lists (git-ignored), for the
# benchmarks and tests. Ferro itself fetches its own copy into the profile.
# The lists are maintained by the EasyList authors under GPLv3 / CC BY-SA 3.0;
# we fetch them at build/run time instead of vendoring them.
set -euo pipefail
dir="$(cd "$(dirname "$0")/.." && pwd)/filter-lists"
mkdir -p "$dir"
for list in easylist easyprivacy; do
  curl -fsSL --retry 3 -o "$dir/$list.txt" "https://raw.githubusercontent.com/easylist/easylist/gh-pages/$list.txt"
  echo "$dir/$list.txt: $(wc -l < "$dir/$list.txt") lines"
done
echo
echo "Use with:  RB_FILTER_LISTS=$dir/easylist.txt:$dir/easyprivacy.txt cargo bench -p rb-privacy"
echo "      or:  ferro --filter-lists=$dir/easylist.txt:$dir/easyprivacy.txt"
