#!/usr/bin/env bash
set -euo pipefail
tag="v$VERSION"
cd dist
files=(Spark-Editor-x64.msi spark-windows-x64.zip spark-editor_amd64.deb spark-linux-x64.tar.gz
  Spark-Editor-arm64.dmg spark-macos-arm64.tar.gz)
for file in "${files[@]}"; do
  sha256sum --check "$file.sha256"
done
# List releases with authentication: the public by-tag endpoint can miss drafts.
release=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" |
  jq -sr --arg tag "$tag" 'add | map(select(.tag_name == $tag)) | if length > 1 then error("Duplicate releases") else .[0] end')
if [[ "$release" == null ]]; then
  gh release create "$tag" --draft --target "$GITHUB_SHA" --title "Spark Editor $VERSION" \
    --notes-file ../tools/distribution/notes.md "${files[@]}" *.sha256
else
  [[ $(jq -r .draft <<< "$release") == true ]] || { echo "Already published, bump Cargo version."; exit 0; }
  id=$(jq -r .id <<< "$release")
  gh release upload "$tag" --clobber "${files[@]}" *.sha256
  gh api -X PATCH "repos/$GITHUB_REPOSITORY/releases/$id" -f target_commitish="$GITHUB_SHA" --silent
fi
