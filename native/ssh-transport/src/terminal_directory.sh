exec /bin/sh -c '
# OpenSSH starts the PTY shell and this exec channel under the same parent.
# Read the sole PTY sibling so other tabs and logins cannot affect this path.
[ -d /proc/self ] && [ -n "$SSH_CONNECTION" ] || exit 1
rows=$(LC_ALL=C ps -o pid=,tty= --ppid "$PPID" 2>/dev/null) || exit 1
set -f
set -- $rows
pid=
while [ "$#" -ge 2 ]; do
    case "$2" in
        pts/*)
            if [ "$1" != "$$" ]; then
                [ -z "$pid" ] || exit 1
                pid=$1
            fi
            ;;
    esac
    shift 2
done
case "$pid" in ""|*[!0-9]*) exit 1;; esac
[ -O "/proc/$pid" ] || exit 1
printf "\nHARBOR_CWD:"
readlink -z "/proc/$pid/cwd" 2>/dev/null
'
