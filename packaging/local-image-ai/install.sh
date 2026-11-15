#!/bin/bash
# Per-user install of Local Image AI, in the layout `local-image --install` uses:
#   install.sh [BINARY]    copy BINARY (default: the release build) to ~/.local/bin/local-image-ai
#                          and add the menu entry and icons under ~/.local/share
#   install.sh --uninstall remove them again
# No sudo. Settings and models are never touched.
set -euo pipefail
app_id=io.github.zdbosoxfan.LocalImageAI
here=$(cd -- "$(dirname -- "$0")" && pwd)
[[ -n ${HOME:-} ]] || { echo 'HOME is not set' >&2; exit 1; }
prefix=$HOME/.local
exe=$prefix/bin/local-image-ai
desktop=$prefix/share/applications/$app_id.desktop
icons=$prefix/share/icons/hicolor
sizes=(16x16 24x24 32x32 48x48 64x64 128x128 256x256 512x512)

refresh_caches() {
  # Best effort, as in Local Image: a missing or failing tool must not undo the files.
  update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
  # Creating a cache in a previously uncached theme can hide other apps' later icons.
  if [[ -e $icons/icon-theme.cache ]]; then
    gtk-update-icon-cache -q -t -f "$icons" 2>/dev/null || true
  fi
}

if [[ ${1:-} == --uninstall ]]; then
  removed=0
  files=("$exe" "$desktop")
  for size in "${sizes[@]}"; do files+=("$icons/$size/apps/$app_id.png"); done
  for f in "${files[@]}"; do
    if [[ -e $f || -L $f ]]; then
      rm -f -- "$f"
      removed=1
    fi
  done
  refresh_caches
  if ((removed)); then
    echo "Removed Local Image AI from $prefix (settings are kept)"
  else
    echo "No Local Image AI install found in $prefix"
  fi
  exit 0
fi

src=${1:-${CARGO_TARGET_DIR:-$here/../../target}/release/local-image-ai}
if [[ ! -f $src || ! -x $src ]]; then
  echo "$src is not an executable: build it with cargo build --release --locked -p local-image-ai, or pass its path" >&2
  exit 1
fi

staged=()
trap 'rm -f -- "${staged[@]}"' EXIT
# Write beside and rename, so a running binary can be replaced and a symlink is replaced, not followed.
place() { # place SOURCE DEST MODE
  mkdir -p -- "$(dirname -- "$2")"
  local tmp
  tmp=$(mktemp -- "$2.XXXXXX")
  staged+=("$tmp")
  cp -- "$1" "$tmp"
  chmod "$3" -- "$tmp"
  mv -f -- "$tmp" "$2"
}

place "$src" "$exe" 755

# Exec quoting from the desktop entry spec: inside the quotes " ` $ \ take a backslash, then the
# string escape doubles every backslash; % becomes %%. TryExec is a plain string.
quoted=
for ((i = 0; i < ${#exe}; i++)); do
  c=${exe:i:1}
  case $c in
    '\') quoted+='\\\\' ;;
    '"') quoted+='\\"' ;;
    '`') quoted+='\\`' ;;
    '$') quoted+='\\$' ;;
    %) quoted+=%% ;;
    *) quoted+=$c ;;
  esac
done
entry=$(mktemp)
staged+=("$entry")
while IFS= read -r line; do
  if [[ $line == 'Exec=local-image-ai' ]]; then
    printf 'Exec="%s"\nTryExec=%s\n' "$quoted" "${exe//\\/\\\\}"
  else
    printf '%s\n' "$line"
  fi
done < "$here/$app_id.desktop" > "$entry"
place "$entry" "$desktop" 644

for size in "${sizes[@]}"; do
  place "$here/icons/hicolor/$size/apps/$app_id.png" "$icons/$size/apps/$app_id.png" 644
done
refresh_caches

echo "Installed Local Image AI into $prefix (run: local-image-ai)"
case ":${PATH:-}:" in
  *":$prefix/bin:"*) ;;
  *) echo "Note: $prefix/bin is not on your PATH" ;;
esac
