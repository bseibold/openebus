#!/usr/bin/env bash
# Reproducible firmware build: builds the images of a git commit in a
# container, so that the same commit gives byte-identical images on any
# machine (your computer and the release workflow on GitHub). See
# docs/releases.md.
#
# usage: tools/repro-build.sh [<commit-ish>] [<board>...]
#   <commit-ish>  commit, tag or branch to build (default HEAD); only
#                 committed files are used (git archive), never the
#                 working tree; submodules, if any, at the commit that
#                 commit records, so they must be checked out
#   <board>       ebus-v5, ebus-c6, ebus-c5 (default: these), devkit-c3,
#                 devkit-c6; built one after the other in one container
# environment:
#   OUT=<dir>              where the images go (default target/repro/<commit>)
#   OPENEBUS_CHANNEL       release channel(s) in the images, comma-separated
#                          (default dev); a release builds "release,beta" 
#   OPENEBUS_TRUSTED_KEYS  keys the firmware trusts (default: all in
#                          firmware/keys/ of that commit)
#   OPENEBUS_DEFINITIONS_KEYS  keys it trusts for device definitions
#                          (default: all in firmware/keys/definitions/)
#   ENGINE=podman|docker   container engine (default: podman if found)
#   EXPECT=<SHA256SUMS>    compare the result with these checksums (e.g. the
#                          ones of a GitHub release); exit code 1 if they differ
#
# Output: unsigned images openebus-<board>-<version>-<channel>.bin and
# SHA256SUMS.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
rev=${1:-HEAD}
shift || true
boards=("$@")
[[ ${#boards[@]} -gt 0 ]] || boards=(ebus-v5 ebus-c6 ebus-c5)

engine=${ENGINE:-}
if [[ -z $engine ]]; then
  if command -v podman >/dev/null; then engine=podman; else engine=docker; fi
fi

IFS=, read -ra channel_list <<<"${OPENEBUS_CHANNEL:-dev}"
for channel in "${channel_list[@]}"; do
  [[ $channel =~ ^[a-z0-9-]{1,15}$ ]] || { echo "invalid channel \"$channel\"" >&2; exit 2; }
done

git=(git -C "$root")
commit=$("${git[@]}" rev-parse --verify "$rev^{commit}")
short=${commit:0:8}
epoch=$("${git[@]}" log -1 --format=%ct "$commit")
# the version (firmware/build.rs): the archive has no tags, so the
# description of the commit goes in; empty before the first tag
describe=$("${git[@]}" describe --tags --match 'v[0-9]*' --abbrev=8 --long "$commit" 2>/dev/null || true)
out=${OUT:-$root/target/repro/$short}
mkdir -p "$out"
out=$(cd "$out" && pwd)

# the build environment of that commit (its Containerfile), tagged by content
containerfile=$("${git[@]}" show "$commit:tools/repro/Containerfile")
tag="openebus-build:$(printf '%s' "$containerfile" | sha256sum | cut -c1-16)"
if ! $engine image inspect "$tag" >/dev/null 2>&1; then
  echo "building the build environment $tag"
  printf '%s' "$containerfile" | $engine build --platform linux/amd64 -t "$tag" -f - "$root/tools/repro"
fi

# git archive leaves out the submodules: each one's committed state, as the
# commit records it, from its checkout
submodules=()
while read -r _ type sha path; do
  [[ $type == commit ]] || continue
  if ! git -C "$root/$path" cat-file -e "$sha^{commit}" 2>/dev/null; then
    echo "submodule $path: commit ${sha:0:8} is not checked out (git submodule update --init)" >&2
    exit 1
  fi
  submodules+=("$path" "$sha")
done < <("${git[@]}" ls-tree -r "$commit")
source_tar() {
  "${git[@]}" archive --format=tar "$commit"
  local i
  for ((i = 0; i < ${#submodules[@]}; i += 2)); do
    git -C "$root/${submodules[i]}" archive --format=tar --prefix="${submodules[i]}/" "${submodules[i + 1]}"
  done
}

echo "building ${boards[*]} of $short (${describe:-no tag}, channel(s) ${OPENEBUS_CHANNEL:-dev}) into $out"
source_tar |
  $engine run --rm -i --platform linux/amd64 \
    -v "$out:/out" \
    -v openebus-cargo-registry:/usr/local/cargo/registry \
    -v openebus-npm-cache:/root/.npm \
    -e OPENEBUS_COMMIT="$short" \
    -e OPENEBUS_COMMIT_TIME="$epoch" \
    -e SOURCE_DATE_EPOCH="$epoch" \
    -e OPENEBUS_DESCRIBE="$describe" \
    -e CHANNELS="${OPENEBUS_CHANNEL:-dev}" \
    -e OPENEBUS_TRUSTED_KEYS="${OPENEBUS_TRUSTED_KEYS:-}" \
    -e OPENEBUS_DEFINITIONS_KEYS="${OPENEBUS_DEFINITIONS_KEYS:-}" \
    -e BOARDS="${boards[*]}" \
    "$tag" bash -c 'tar -x -i -C /openebus && exec bash /openebus/tools/repro/build-inside.sh'

if [[ -n ${EXPECT:-} ]]; then
  expect=$(cd "$(dirname "$EXPECT")" && pwd)/$(basename "$EXPECT")
  if (cd "$out" && sha256sum --quiet -c "$expect"); then
    echo "identical to $EXPECT"
  else
    echo "DIFFERENT from $EXPECT" >&2
    exit 1
  fi
fi
