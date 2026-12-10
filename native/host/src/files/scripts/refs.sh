exec 2>/dev/null
bp_pwd() { pwd -W || pwd; }
cd "$1" || exit 0
name=$2
bp_dirs() {
  top=$(git rev-parse --show-toplevel 2>/dev/null) && [ -n "$top" ] || return 1
  # git names the top by its real path (macOS: /private/var/... for /var/...); the History compares it with the path the person
  # opened, so keep the folder's path as we were given it: the same folder, reached the way "$1" reached it (not on Windows' C:/...)
  case $top in /*) lt=$(cd "./$(git rev-parse --show-cdup)" && pwd) && [ "$lt" != "$top" ] && [ "$(cd "$lt" && pwd -P)" = "$(cd "$top" && pwd -P)" ] && top=$lt ;; esac
  gd=$(cd "$(git rev-parse --git-common-dir)" && bp_pwd) || exit 0
}
bp_head_and_base() {
  h=$(git rev-parse -q --verify HEAD) && printf 'head\tHEAD\t%s\n' "$h"
  for b in origin/HEAD origin/main origin/master main master; do
    m=$(git merge-base HEAD "$b" 2>/dev/null) || continue
    [ "$m" != "$h" ] && printf 'base\t%s\t%s\n' "$(git rev-parse --abbrev-ref "$b" 2>/dev/null || echo "$b")" "$m"
    break
  done
}
bp_labels() {
  git for-each-ref --sort=-committerdate --count=40 --format='branch%09%(refname:short)%09%(objectname)' refs/heads refs/remotes
  git for-each-ref --sort=-creatordate --count=40 --format='tag%09%(refname:short)%09%(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end)' refs/tags
}
bp_commits() {
  git log -n 40 --format='commit%x09%h %s%x09%H' -- '*.kicad_[ps]c[bh]'
}
bp_checkpoints() {
  git for-each-ref --sort=-committerdate --format='turn%09%(refname)%09%(objectname)' "refs/backplane/checkpoints/$name/turn/"
  git for-each-ref --sort=-committerdate --count=40 --format='snap%09%(refname)%09%(objectname)' "refs/backplane/snapshots/$name/" | awk -F'\t' '$2 ~ /\/[0-9]+$/'
}
bp_unborn() {
  common=$(git rev-parse --git-common-dir -q --verify HEAD)
  [ "$?" = 1 ] && [ -n "$common" ]
}
bp_header() {
  bp_dirs "$@" && printf '%s\n%s\n' "$gd" "$top"
}
# Frame section output so the hub can detect shell startup diagnostics and
# preserve their position by rendering the whole chooser with the original script.
case ${3:-} in
  --header) section=bp_header ;;
  --head-and-base) section=bp_head_and_base ;;
  --labels) section=bp_labels ;;
  --commits) section=bp_commits ;;
  --unborn) section=bp_unborn ;;
  --checkpoints) section=bp_checkpoints ;;
  *) section= ;;
esac
if [ -n "$section" ]; then
  printf '\0'
  "$section" "$@" || exit 1
  printf '\0'
  exit
fi
if bp_dirs "$@"; then
  printf '%s\n%s\n' "$gd" "$top"
  [ "${3:-}" = --dirs ] && exit 0
  bp_head_and_base
  bp_labels
  bp_commits
  bp_checkpoints
else
  top=$(bp_pwd)
  printf '%s\n%s\n' "$top/.backplane/history.git" "$top"
fi