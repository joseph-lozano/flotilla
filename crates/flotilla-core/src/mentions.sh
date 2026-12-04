#!/bin/bash
# What a composer can offer after / or @ from a thread's repo, read in its VM: the repo's own
# Claude Code skills and commands, as JSON lines (the server adds its own, and Claude Code's
# built-ins: `crate::mentions`):
#   {"kind":"skill|command","name","description","harness","dir","path","insert","shadowed"}
# `insert` is the text that invokes it, at the very start of a prompt. `shadowed` marks a later
# file with a name already listed (Claude Code uses the first). Claude Code names a skill by its
# folder. Then a last line with the repo's files (tracked, or new and not ignored), capped at
# $MAX_FILES:
#   {"kind":"files","repo","truncated","files":[…]}
set -u
H=${HOME:-/home/user}
CAP=${MAX_FILES:-20000}
# $REPO: the project's folder under ~; otherwise the only git repo directly under ~.
REPO=${REPO:+$H/$REPO}
[ -n "$REPO" ] && [ ! -d "$REPO/.git" ] && REPO=
if [ -z "$REPO" ]; then
  for g in "$H"/*/.git; do [ -e "$g" ] && { [ -z "$REPO" ] && REPO=${g%/.git} || REPO=MANY; }; done
  [ "$REPO" = MANY ] && REPO=
fi
shopt -s nullglob dotglob globstar

# Manifest: harness <TAB> kind <TAB> dir <TAB> file <TAB> rel (path under dir, for names)
# In Claude Code's lookup order; later duplicates are shadowed.
emit() { # harness kind dir glob…
  local h=$1 k=$2 d=$3; shift 3
  [ -d "$d" ] || return 0
  local f
  for f in "$@"; do printf '%s\t%s\t%s\t%s\t%s\n' "$h" "$k" "$d" "$f" "${f#"$d"/}"; done
}
manifest() {
  [ -n "$REPO" ] || return 0
  # Skills are <dir>/<name>/SKILL.md, one level.
  emit claude-code skill   "$REPO/.claude/skills"   "$REPO"/.claude/skills/*/SKILL.md
  emit claude-code command "$REPO/.claude/commands" "$REPO"/.claude/commands/**/*.md
}

manifest | awk -F'\t' '
function jesc(s) { gsub(/\\/, "\\\\", s); gsub(/"/, "\\\"", s); gsub(/\t/, " ", s); gsub(/\r/, "", s);
  gsub(/[\001-\037]/, " ", s); return "\"" s "\"" }
function unq(s,  q) { sub(/^[ \t]+/, "", s); sub(/[ \t]+$/, "", s); q = substr(s, 1, 1)
  if (length(s) >= 2 && (q == "\"" || q == SQ) && substr(s, length(s)) == q) s = substr(s, 2, length(s) - 2)
  return s }
BEGIN { SQ = sprintf("%c", 39) }
{
  h = $1; k = $2; d = $3; f = $4; rel = $5
  name = ""; desc = ""; body1 = ""; hidden = 0; state = 0; block = ""; n = 0
  while ((getline line < f) > 0) {
    n++
    if (n == 1 && line ~ /^---[ \t]*$/) { state = 1; continue }
    if (state == 1) {
      if (line ~ /^---[ \t]*$/) { state = 2; continue }
      if (block != "" && line ~ /^[ \t]+[^ \t]/) {            # folded/literal block continuation
        sub(/^[ \t]+/, "", line); desc = (desc == "" ? line : desc " " line); continue }
      block = ""
      if (match(line, /^name:[ \t]*/))        name = unq(substr(line, RLENGTH + 1))
      else if (match(line, /^description:[ \t]*/)) {
        v = substr(line, RLENGTH + 1)
        if (v ~ /^[>|][-+]?[ \t]*$/) { block = "desc"; desc = "" } else desc = unq(v)
      }
      else if (line ~ /^user-invocable:[ \t]*false/) hidden = 1
      continue
    }
    if (body1 == "" && line !~ /^[ \t]*$/ && line !~ /^#/) { body1 = line; if (state != 1) break }
  }
  close(f)
  if (hidden) next
  if (k == "skill") {
    nm = rel; sub(/\/SKILL\.md$/, "", nm); sub(/.*\//, "", nm)   # Claude names a skill by its folder
  } else {
    nm = rel; sub(/\.md$/, "", nm); gsub(/\//, ":", nm)          # and namespaces subfolders as a:b
  }
  if (desc == "" && k == "command") desc = body1
  i = ++cnt; H[i] = h; K[i] = k; D[i] = d; F[i] = f; N[i] = nm; DS[i] = desc
  key = h SUBSEP nm; seen[key]++; S[i] = (seen[key] > 1)
}
END {
  for (i = 1; i <= cnt; i++) {
    h = H[i]; nm = N[i]; ins = "/" nm
    printf "{\"kind\":%s,\"name\":%s,\"description\":%s,\"harness\":%s,\"dir\":%s,\"path\":%s,\"insert\":%s,\"shadowed\":%s}\n",
      jesc(K[i]), jesc(nm), jesc(DS[i]), jesc(h), jesc(D[i]), jesc(F[i]), jesc(ins), S[i] ? "true" : "false"
  }
}'

# Repo files: tracked + untracked-not-ignored, NUL-safe, capped.
if [ -n "$REPO" ]; then
  git -C "$REPO" ls-files -z --cached --others --exclude-standard 2>/dev/null | head -z -n $((CAP + 1)) \
  | jq -c -R -s --arg repo "$REPO" --argjson cap "$CAP" \
      'split("\u0000") | map(select(. != "")) | unique as $f
       | {kind:"files",repo:$repo,truncated:(($f|length) > $cap),files:$f[0:$cap]}'
else
  printf '{"kind":"files","repo":null,"truncated":false,"files":[]}\n'
fi
