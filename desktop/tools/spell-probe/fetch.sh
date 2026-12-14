#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
dest=target/spell-dicts
mkdir -p "$dest"
rev=79195b017e6d70151337856c59e7d13d311d6630
for name in ru_RU en_US; do
    case "$name" in
        ru_RU) folder=ru_RU ;;
        en_US) folder=en ;;
    esac
    for file in "$name.aff" "$name.dic" "README_$name.txt"; do
        curl -fsSL --retry 2 "https://raw.githubusercontent.com/LibreOffice/dictionaries/$rev/$folder/$file" -o "$dest/$file"
    done
done
