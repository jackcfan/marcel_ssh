target=$(printf "$1"; printf x);
target=${target%x};
real=;
if [ -L "$target" ]; then
real=$(readlink -f "$target" 2>/dev/null) || exit 8;
[ -n "$real" ] || exit 8;
target=$real;
fi;
case "$target" in
*/*) dir=${target%/*};;
*) dir=.;;
esac;
base=${target##*/};
sidecar="$dir/.$base.marcel-upload-$$";
umask 077;
trap "rm -f \"\$sidecar\"" EXIT;
trap "rm -f \"\$sidecar\"; exit 1" HUP INT TERM;
cat /dev/null > "$sidecar" || exit 4;
printf "SIDECAR:%s\000" "$sidecar";
cat > "$sidecar" || exit 4;
trap - EXIT;
exit 0;
