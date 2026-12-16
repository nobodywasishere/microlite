#!/bin/sh
# Bundle real sources so definitions open even without a local Crystal install.
set -eu
cd "$(dirname "$0")"
root=${1:?Usage: ./bundle-stdlib.sh /path/to/crystal-install}
src="$root/share/crystal/src"
if [ ! -f "$src/string.cr" ]; then src="$root/src"; fi
dest=extension/stdlib
mkdir -p "$dest"
cp "$root/LICENSE" "$root/NOTICE.md" "$dest/"
while IFS= read -r file; do
  mkdir -p "$dest/$(dirname "$file")"
  cp "$src/$file" "$dest/$file"
done <stdlib.txt
cp stdlib.txt "$dest/index.txt"
