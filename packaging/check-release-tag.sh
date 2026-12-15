#!/usr/bin/env bash
# Usage: check-release-tag.sh <remote> <tag> <commit>
# Succeeds when <tag> does not exist on <remote> yet, or already points at
# <commit>. Fails when it points at another commit or the lookup fails.
set -uo pipefail
remote=$1
tag=$2
commit=$3

refs=$(git ls-remote --exit-code --tags "$remote" "refs/tags/$tag" "refs/tags/$tag^{}")
status=$?
case $status in
  0) ;;
  2)
    echo "$tag does not exist yet; the release will tag $commit."
    exit 0
    ;;
  *)
    echo "::error::Could not look up $tag (git ls-remote exit code $status)."
    exit 1
    ;;
esac

# An annotated tag is listed twice; its ^{} line names the commit.
tagged=$(awk -v plain="refs/tags/$tag" -v peeled="refs/tags/$tag^{}" \
  '$2 == plain { t = $1 } $2 == peeled { p = $1 } END { print (p != "" ? p : t) }' <<< "$refs")
if [ "$tagged" != "$commit" ]; then
  echo "::error::$tag already points at ${tagged:-an unknown commit}, not $commit. Bump the version in Cargo.toml for a new release."
  exit 1
fi
echo "$tag already points at $commit."
