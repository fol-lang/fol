#!/usr/bin/env bash
# Bind one routine of a C header using the package's `build.fol` C-import contract.
# Usage: with the env below set, `bind-each.sh <routine>` prints OK|name|... or NO|name|...|reason.
# env: SP (package dir with build.fol and native/) ALIAS DECLS (one prototype per line)
#      OPAQUE (lines `T` or `T=destroy`) FNPTR (fn-pointer typedef names) PTRT (typedefs that are pointers)
#      optional: TARGET (default x86_64-unknown-linux-gnu) FNPTR_SIGS (`name|params`) KEPT=1 KEEPER_FNPTR
#      KEEPER_SETTER KEEPER_SETTER_HANDLE CHAR_TYPEDEFS EXTRA
# Note: `$d/o.toml` is written as a diagnostic draft; `fol tool bind c` reads header/provider/overlay
#       declarations from `$SP/build.fol` (`--alias` and `--target` only).
set -u
n="$1"; d="$SP/each/$n"; mkdir -p "$d"
decl=$(grep -m1 -P "\b${n}\s*\(" "$DECLS" | sed -E 's#/\*[^*]*\*/##g' || true)
[ -z "$decl" ] && { echo "NO|$n||no declaration found"; exit 0; }
dz_of() { grep -m1 -oP "^$1=\K\w+" "$OPAQUE" || true; }
is_opaque() { grep -qP "^$1(=|\$)" "$OPAQUE"; }
is_fnptr() { [ -s "$FNPTR" ] && grep -qx "$1" "$FNPTR"; }
is_ptrt() { [ -s "$PTRT" ] && grep -qx "$1" "$PTRT"; }
chars="${CHAR_TYPEDEFS:-char}"
args=$(printf '%s' "$decl" | sed -E 's/^[^(]*\(//; s/\)\s*;?\s*$//' | perl -pe 's/\(([^()]*)\)/"(" . ($1 =~ s#,#;#gr) . ")"/ge')
IFS=',' read -ra parts <<< "$args"
doms=""; borrows=""; produce=""; out=""; cb=""; cbtype=""; cbsig=""; ctx=""; consumes=""; idx=0; ncb=0
for raw in "${parts[@]}"; do
  a=$(printf '%s' "$raw" | sed -E 's/^\s+|\s+$//g')
  core=$(printf '%s' "$a" | sed -E 's/\b(const|unsigned|struct|volatile)\b//g; s/^\s+|\s+$//g')
  first=$(printf '%s' "$core" | grep -oP '^\w+' || true)
  if printf '%s' "$a" | grep -q '(\*' || is_fnptr "$first"; then
    nm=$(printf '%s' "$a" | grep -oP '\(\*\s*\K\w+' || printf '%s' "$core" | grep -oP '^\w+\s+\K\w+$' || true)
    [ -z "$nm" ] && nm="arg$idx"
    ncb=$((ncb+1))
    if [ -z "$cb" ]; then
      cb="$nm"; cbtype="$first"
      if printf '%s' "$a" | grep -q '(\*'; then cbsig=$(printf '%s' "$a" | grep -oP '\)\s*\(\K[^)]*' | tr ';' ',')
      elif [ -s "${FNPTR_SIGS:-/dev/null}" ]; then cbsig=$(grep -m1 -P "^${first}\|" "$FNPTR_SIGS" | cut -d'|' -f2-); fi
    fi
    idx=$((idx+1)); continue
  fi
  if printf '%s' "$core" | grep -qP '^\w+[\s*]+\w+$'; then nm=$(printf '%s' "$core" | grep -oP '\w+$'); else nm="arg$idx"; fi
  if [ -z "$ctx" ] && printf '%s' "$core" | grep -qP '^void\s*\*\s*(\w+)?$'; then ctx="$nm"; idx=$((idx+1)); continue; fi
  if is_opaque "$first"; then
    t="$first"
    if printf '%s' "$core" | grep -qP "^${t}\s*\*\*" || { is_ptrt "$t" && printf '%s' "$core" | grep -qP "^${t}\s*\*"; }; then
      [ -z "$produce" ] && { produce="$t"; out="$nm"; doms="$doms $t"; }
    elif printf '%s' "$core" | grep -qP "^${t}\s*\*" || is_ptrt "$t"; then
      doms="$doms $t"
      if [ "$(dz_of "$t")" = "$n" ] && [ -z "$consumes" ]; then consumes="$t"; else borrows="$borrows\"$nm\","; fi
    fi
  fi
  idx=$((idx+1))
done
ret=$(printf '%s' "$decl" | sed -E "s/\b${n}\s*\(.*//; s/^SQLITE_API\s+//; s/^XMLPARSEAPI\((.*)\)\s*$/\1/; s/\s+$//")
rt=$(printf '%s' "$ret" | grep -oP '^\w+(?=\s*\*$)' || printf '%s' "$ret" | grep -oP '^\w+$' || true)
if [ -z "$produce" ] && [ -n "$rt" ] && is_opaque "$rt" && [ -n "$(dz_of "$rt")" ] && [ "$(dz_of "$rt")" != "$n" ]; then
  if printf '%s' "$ret" | grep -q '\*' || is_ptrt "$rt"; then produce="$rt"; doms="$doms $rt"; fi
fi
# Text positions inside the callback signature.
strs=""; lists=""; sigfirst=""
if [ -n "$cbsig" ]; then
  IFS=',' read -ra sp <<< "$cbsig"; p=0
  for s in "${sp[@]}"; do
    s=$(printf '%s' "$s" | sed -E 's/^\s+|\s+$//g')
    [ $p = 0 ] && sigfirst="$s"
    for ct in $chars; do
      if printf '%s' "$s" | grep -qP "^const\s+${ct}\s*\*\s*\*\s*(\w+)?\$"; then lists="$lists$p,"; fi
      if printf '%s' "$s" | grep -qP "^const\s+${ct}\s*\*\s*(\w+)?\$"; then strs="$strs$p,"; fi
    done
    p=$((p+1))
  done
fi
setter_needed=0
{
  echo "version = 1"; echo
  for t in $(printf '%s\n' $doms | sort -u); do
    dz="$(dz_of "$t")"
    if [ -n "$dz" ]; then
      echo "[handle.$t]"; echo "destroy = \"$dz\""
      if [ -n "${KEEPER_SETTER:-}" ] && [ "$n" != "$KEEPER_SETTER" ] && [ -n "$cb" ] && [ -z "$ctx" ] && printf '%s' "$sigfirst" | grep -qP '^void\s*\*'; then
        echo "context_setter = \"$KEEPER_SETTER\""; setter_needed=1
      fi
      echo
      if [ "$dz" != "$n" ]; then echo "[routine.$dz]"; echo 'error = "infallible"'; echo "handle = \"$t\""; echo 'handle_role = "consumes"'; echo; fi
    else
      echo "[handle.$t]"; echo "record = \"$t\""; echo
    fi
  done
  if [ $setter_needed = 1 ]; then echo "[routine.$KEEPER_SETTER]"; echo 'error = "infallible"'; echo "handle_borrows = [\"${KEEPER_SETTER_HANDLE:-arg0}\"]"; echo; fi
  echo "[routine.$n]"
  if [ -n "$produce" ]; then
    if [ -n "$out" ]; then echo 'error = "status"'; echo 'status_ok = [0]'; echo 'status_error = [1]'; echo "out = \"$out\""; else echo 'error = "infallible"'; fi
    echo "handle = \"$produce\""; echo 'handle_role = "produces"'
  elif [ -n "$consumes" ]; then
    echo 'error = "infallible"'; echo "handle = \"$consumes\""; echo 'handle_role = "consumes"'
  else
    echo 'error = "infallible"'
  fi
  [ -n "$borrows" ] && echo "handle_borrows = [${borrows%,}]"
  if [ -n "$cb" ]; then
    ctxval="${ctx:-none}"; keep=0
    [ -n "$ctx" ] && [ -n "$borrows" ] && [ "${KEPT:-0}" = 1 ] && keep=1
    if [ -z "$ctx" ] && [ -n "$borrows" ] && [ "${KEPT:-0}" = 1 ] && [ -s "${KEEPER_FNPTR:-/dev/null}" ] && grep -qx "${cbtype:-}" "$KEEPER_FNPTR"; then ctxval="keeper"; keep=1; fi
    if [ $setter_needed = 1 ]; then ctxval="keeper"; keep=1; fi
    echo "callback = \"$cb\""; echo "callback_context = \"$ctxval\""
    if [ $keep = 1 ]; then firstb=$(printf "%s" "$borrows" | grep -oP "^\"\K[^\"]+"); echo "callback_kept_by = \"$firstb\""; fi
    [ -n "$strs" ] && echo "callback_strings = [${strs%,}]"
    [ -n "$lists" ] && echo "callback_string_lists = [${lists%,}]"
  fi
  echo
} > "$d/o.toml"
cd "$SP"
out=$(FOL_INTEROP_GCC=$(command -v gcc) FOL_INTEROP_TEMP="$SP/tmpd" \
  "${FOLC:-folc}" tool bind c --alias "$ALIAS" \
  --target "${TARGET:-x86_64-unknown-linux-gnu}" ${EXTRA:-} 2>&1)
tag="ret=$ret cb=$ncb"
if printf '%s' "$out" | grep -q "bound .* routine"; then echo "OK|$n|$tag"; else
  reason=$(printf '%s' "$out" | sed -E 's/\x1b\[[0-9;]*m//g' | grep -oP "(?<=A100[0-9]\] ).*" | grep -v "^'${n}'" | head -1)
  [ -z "$reason" ] && reason=$(printf '%s' "$out" | sed -E 's/\x1b\[[0-9;]*m//g' | grep -oP "(?<=A100[0-9]\] ).*" | head -1)
  [ -z "$reason" ] && reason=$(printf '%s' "$out" | tr '\n' ' ' | sed -E 's/\x1b\[[0-9;]*m//g' | grep -oP '(?<=BUILD.{7}).{0,140}' | head -1)
  echo "NO|$n|$tag|$reason"
fi
