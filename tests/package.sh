#!/usr/bin/env bash
set -euo pipefail

version=$(node -p 'require("./package.json").version')
package="$PWD/dist/roomkey-$version.tgz"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export npm_config_cache="$scratch/cache" npm_config_offline=true
mkdir "$scratch/sample shop"
cd "$scratch/sample shop"
git init -q -b main
git config core.hooksPath /dev/null
git -c user.name=Fixture -c user.email=fixture@example.invalid commit --no-gpg-sign --allow-empty -qm "Initial commit"
cli=.git/roomkey/roomkey
npx --offline --yes --package="$package" roomkey init
test "$("$cli" --version)" = "roomkey $version"
export npm_config_cache="$scratch/empty"
"$cli" demo
"$cli" status
path=$("$cli" create login)
test -d "$path"
test "$(git -C "$path" branch --show-current)" = roomkey/login
echo draft > "$path/pending"
if "$cli" finish login; then exit 1; fi
test "$(cat "$path/pending")" = draft
rm "$path/pending"
"$cli" clean --dry-run
test -d "$path"
"$cli" clean
test ! -e "$path"
test -z "$(git branch --list roomkey/login)"
"$cli" uninstall
test ! -e "$cli"
test -z "$(git status --porcelain)"
