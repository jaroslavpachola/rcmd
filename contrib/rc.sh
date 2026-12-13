# rcmd shell wrapper for bash / zsh / any POSIX shell - mc's
# mc-wrapper.sh, doing the one thing a program cannot do for itself:
# leave the shell in the directory you were last looking at.
#
#   . /path/to/rc.sh          (or copy the function into ~/.bashrc)
#   rc [rcmd arguments...]
#
# rcmd writes its last active directory to a file on exit (-P); the
# function reads it, removes it and cds. A run that ends in a crash, or
# in a directory that has since gone away, leaves the shell where it was.
#
# The file is made by mktemp, not named after the shell's pid where
# anyone could put a link first; the variables are local (`status` is
# read-only in zsh, and a global in bash).

rc() {
    local rc_file rc_status rc_pwd
    rc_file=$(mktemp "${TMPDIR:-/tmp}/rc-pwd.XXXXXX") || return
    rcmd -P "$rc_file" "$@"
    rc_status=$?
    if [ -r "$rc_file" ]; then
        rc_pwd=$(cat -- "$rc_file")
        if [ -n "$rc_pwd" ] && [ -d "$rc_pwd" ] && [ "$rc_pwd" != "$PWD" ]; then
            cd -- "$rc_pwd" || true
        fi
    fi
    rm -f -- "$rc_file"
    return $rc_status
}
