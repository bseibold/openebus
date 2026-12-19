#!/usr/bin/env bash
# Finishes a release on GitHub from your computer, after the release workflow
# made the draft (push the tag first): rebuilds the images reproducibly and
# compares them with the draft's, checks the build provenance, signs them
# with the release key (decrypted with gpg only into a pipe, never into a
# file), checks the signed images, writes release notes, uploads, publishes,
# rebuilds the update server and waits until it offers the new version. Asks before
# anything changes on GitHub. See docs/releases.md.
#
# usage: tools/release.sh [--dry-run] [--notes <file>] <tag>
#   <tag>           e.g. v0.1.0-beta.2 (a version with "-" is a pre-release:
#                   channel beta only; otherwise release and beta)
#   --dry-run       stop before uploading (everything is built and checked)
#   --notes <file>  release notes; default: a generated draft
#                   (<dir>/notes.md), opened in $EDITOR before publishing
# environment:
#   OPENEBUS_RELEASE_KEY_GPG  the encrypted private key
#                   (default ~/.config/openebus/release-1.pem.gpg)
#   OPENEBUS_RELEASE_KEYS     key names the release trusts (default: the
#                   repository variable OPENEBUS_RELEASE_KEYS)
#   OPENEBUS_DEFINITIONS_KEYS definitions key names the release trusts
#                   (default: the repository variable of that name)
#   ENGINE          podman or docker (tools/repro-build.sh)
#
# Needs: git, gh (logged in), gpg, podman or docker, cargo. Work directory:
# target/release-<tag>/ (ci/: the draft's checksums, unsigned/: own build,
# signed/: what is uploaded, notes.md).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dry_run=false
notes=""
tag=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --dry-run) dry_run=true ;;
    --notes) notes=${2:?--notes needs a file}; shift ;;
    -h|--help) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) [[ -z $tag ]] || { echo "one tag only" >&2; exit 2; }; tag=$1 ;;
  esac
  shift
done
[[ -n $tag ]] || { echo "usage: $0 [--dry-run] [--notes <file>] <tag>" >&2; exit 2; }
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "not a version tag: $tag" >&2; exit 2; }
version=${tag#v}
keyfile=${OPENEBUS_RELEASE_KEY_GPG:-$HOME/.config/openebus/release-1.pem.gpg}

step() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }
for tool in git gh gpg cargo jq curl python3; do
  command -v $tool >/dev/null || fail "$tool not found"
done
[[ -f $keyfile ]] || fail "no encrypted release key at $keyfile (set OPENEBUS_RELEASE_KEY_GPG)"
cd "$root"
gh auth status >/dev/null 2>&1 || fail "gh is not logged in (gh auth login)"
repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner)

step "tag $tag"
git fetch --quiet --tags --force origin
commit=$(git rev-parse --verify "$tag^{commit}") || fail "no tag $tag (pushed?)"
cargo_version=$(git show "$commit:firmware/Cargo.toml" | sed -n 's/^version *= *"\(.*\)"/\1/p' | head -1)
[[ $cargo_version == "$version" ]] || fail "firmware/Cargo.toml of $tag says $cargo_version"
echo "commit ${commit:0:8}, $(git log -1 --format=%s "$commit")"

if [[ $version == *-* ]]; then channels=beta; else channels=release,beta; fi
keys=${OPENEBUS_RELEASE_KEYS:-$(gh variable get OPENEBUS_RELEASE_KEYS 2>/dev/null || true)}
[[ -n $keys ]] || fail "release keys unknown: set OPENEBUS_RELEASE_KEYS"
trust=()
IFS=, read -ra key_names <<<"$keys"
for name in "${key_names[@]}"; do
  [[ $name != test ]] || fail "the test key in OPENEBUS_RELEASE_KEYS"
  trust+=(--trust "firmware/keys/$name.pub.pem")
done
defs_keys=${OPENEBUS_DEFINITIONS_KEYS:-$(gh variable get OPENEBUS_DEFINITIONS_KEYS 2>/dev/null || true)}
[[ -n $defs_keys ]] || fail "definitions keys unknown: set OPENEBUS_DEFINITIONS_KEYS"
IFS=, read -ra key_names <<<"$defs_keys"
for name in "${key_names[@]}"; do
  [[ $name != test ]] || fail "the test key in OPENEBUS_DEFINITIONS_KEYS"
done
echo "channels $channels, keys $keys, definitions keys $defs_keys"

step "draft release"
release=$(gh release view "$tag" --json isDraft,isPrerelease,assets) \
  || fail "no release $tag yet: wait for the release workflow (gh run list --workflow release.yml)"
[[ $(jq -r .isDraft <<<"$release") == true ]] || fail "$tag is already published"
dir=$root/target/release-$tag
rm -rf "$dir/ci" "$dir/unsigned" "$dir/signed"
mkdir -p "$dir/ci"
gh release download "$tag" -p SHA256SUMS -D "$dir/ci"
cat "$dir/ci/SHA256SUMS"

step "reproducible build (the first one builds the container: about 10 minutes)"
OPENEBUS_CHANNEL=$channels OPENEBUS_TRUSTED_KEYS=$keys OPENEBUS_DEFINITIONS_KEYS=$defs_keys \
  OUT=$dir/unsigned \
  EXPECT=$dir/ci/SHA256SUMS tools/repro-build.sh "$tag" \
  || fail "the own build differs from the draft's images: do not sign"

step "build provenance"
shopt -s nullglob
images=("$dir"/unsigned/openebus-*.bin)
[[ ${#images[@]} -gt 0 ]] || fail "no images"
for image in "${images[@]}"; do
  # the same bytes as the draft's image, so its attestation applies
  gh attestation verify "$image" --repo "$repo" >/dev/null \
    || fail "$(basename "$image"): no build provenance from $repo"
  echo "attested $(basename "$image")"
done

step "sign with $(basename "$keyfile")"
cargo build --quiet --release --locked -p openebus-cli
openebus=$root/target/release/openebus
# decrypted into a pipe, read once for all images
"$openebus" image sign --key <(gpg --quiet --decrypt "$keyfile") \
  --out-dir "$dir/signed" "${images[@]}" | grep '^written'
for image in "${images[@]}"; do
  name=$(basename "$image")
  signed=$dir/signed/$name
  "$openebus" image verify "${trust[@]}" "$signed" >/dev/null || fail "$name: not signed by a release key"
  # exactly the checked image, with the signature after it
  cmp -s -n "$(stat -c %s "$image")" "$image" "$signed" || fail "$name: does not start with the built image"
  show=$("$openebus" image show "$signed")
  field() { sed -n "s/^$1: *//p" <<<"$show"; }
  [[ $(field version) == "$version" ]] || fail "$name: version $(field version)"
  [[ $(field commit) == "${commit:0:8}" ]] || fail "$name: commit $(field commit)"
  [[ $(field dirty) == no ]] || fail "$name: dirty build"
  [[ $name == *-"$(field channel)".bin ]] || fail "$name: channel $(field channel)"
  echo "checked $name"
done
cp "$dir"/unsigned/boot-*.bin "$dir/signed/"
(cd "$dir/signed" && sha256sum -- *.bin > SHA256SUMS)

step "release notes"
if [[ -z $notes ]]; then
  notes=$dir/notes.md
  [[ -f $notes ]] || python3 tools/pages/release_notes.py "$tag" "$dir/signed" "$repo" > "$notes"
  if [[ -t 0 && -n ${EDITOR:-} ]] && ! $dry_run; then
    "$EDITOR" "$notes"
  fi
fi
[[ -s $notes ]] || fail "empty release notes $notes"
echo "notes: $notes"

if $dry_run; then
  step "dry run: nothing uploaded"
  ls -l "$dir/signed"
  exit 0
fi

step "publish"
ls -l "$dir/signed"
read -r -p "upload these and publish $tag? [y/N] " answer
[[ $answer == y ]] || { echo "not published"; exit 1; }
gh release upload "$tag" "$dir"/signed/* --clobber
gh release edit "$tag" --notes-file "$notes" --draft=false
echo "published: $(gh release view "$tag" --json url --jq .url)"

step "update server"
# on main: GitHub Pages does not serve a deployment made from a tag
started=$(date -u +%Y-%m-%dT%H:%M:%SZ)
gh workflow run pages.yml --ref main
run=""
for _ in $(seq 12); do
  sleep 5
  run=$(gh run list --workflow pages.yml --event workflow_dispatch --branch main --limit 5 \
    --json databaseId,createdAt --jq "[.[] | select(.createdAt >= \"$started\")][-1].databaseId // empty")
  [[ -z $run ]] || break
done
[[ -n $run ]] || fail "the update server workflow did not start: gh workflow run pages.yml --ref main"
gh run watch "$run" --exit-status >/dev/null || fail "update server workflow failed: gh run view $run --log-failed"
site="https://${repo%%/*}.github.io/${repo#*/}"
IFS=, read -ra channel_list <<<"$channels"
for image in "${images[@]}"; do
  board=$(basename "$image" | sed "s/^openebus-\(.*\)-$version-.*\.bin$/\1/")
  for channel in "${channel_list[@]}"; do
    [[ $image == *-"$channel".bin ]] || continue
    # GitHub Pages caches for up to 10 minutes
    for _ in $(seq 24); do
      got=$(curl -fsS "$site/updates/$board/$channel/manifest.json?$(date +%s)" | jq -r .version) || got="(none)"
      [[ $got == "$version" ]] && break
      sleep 30
    done
    if [[ $got == "$version" ]]; then echo "$board $channel: $got"; else echo "$board $channel: $got, expected $version" >&2; fi
  done
done
echo "web flasher: $site/"
