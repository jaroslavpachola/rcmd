#!/bin/sh
# The fixtures docs/MANUAL-TESTING.md walks through: awkward names, odd
# file types, archives, a git repository, big and sparse files. Every
# file goes under the directory given (default ./rcmd-playground), and
# nothing outside it is touched. Run it again to start over.
#
#   sh tests/manual/playground.sh [DIR]

set -eu
root=${1:-./rcmd-playground}
case $root in
    /|"$HOME"|"$HOME"/) echo "refusing to use $root" >&2; exit 2 ;;
esac
if [ -e "$root" ]; then
    chmod -R u+rwx "$root" 2>/dev/null || true
    rm -rf "$root"
fi
mkdir -p "$root"
cd "$root"

# --- names -------------------------------------------------------------
mkdir names
(
    cd names
    : > 'plain.txt'
    : > 'with space.txt'
    : > ' leading-space'
    : > 'trailing-space '
    : > "quote'single"
    : > 'quote"double'
    : > 'dollar$HOME'
    : > 'star*and?question'
    : > '-starts-with-dash'
    : > 'back\slash'
    : > 'ends-with-backslash\'
    : > 'čeština-ěščřžýáíé.txt'
    : > '日本語のファイル名.txt'
    : > '中文文件名称很长很长很长很长很长很长很长很长很长.txt'
    : > 'emoji-📁🎉.txt'
    : > "$(printf 'combining-e\314\201-acute.txt')"   # e + U+0301
    : > "$(printf 'newline\nin-name.txt')"
    : > "$(printf 'tab\tin-name.txt')"
    : > "$(printf 'del\177char.txt')"
    : > "$(printf 'rlo-invoice\342\200\256fdp.exe')"   # U+202E
    : > "$(printf 'bad-utf8-\377\376.txt')"
    long=$(printf 'L%.0s' $(seq 1 240))
    : > "$long"                                      # 240 bytes: near NAME_MAX
    mkdir "$(printf 'esc-dir-\033]0;PWNED\007')"     # an OSC in a directory name
    mkdir 'dir with spaces'
    mkdir "$(printf 'dir-\303\251-utf8')"
)

# --- kinds -------------------------------------------------------------
mkdir kinds
(
    cd kinds
    printf '#!/bin/sh\necho hello from script\n' > script.sh
    chmod 755 script.sh
    printf 'text\n' > target.txt
    ln -s target.txt link-to-file
    ln -s ../names link-to-dir
    ln -s nowhere broken-link
    ln -s . loop-self
    mkdir loop && ln -s .. loop/up
    ln target.txt hardlink-a
    ln target.txt hardlink-b
    mkfifo fifo 2>/dev/null || true
    mkdir locked && : > locked/secret && chmod 000 locked
    : > readonly.txt && chmod 444 readonly.txt
    mkdir sticky && chmod 1777 sticky
    : > setuid-like && chmod 4755 setuid-like
)

# --- content -----------------------------------------------------------
mkdir content
(
    cd content
    seq 1 200000 > numbers.txt                              # ~1.3 MB, many lines
    awk 'BEGIN { for (i = 0; i < 300000; i++) printf "x" }' > one-long-line.txt
    printf 'line one\r\nline two\r\n' > crlf.txt
    printf 'no newline at end' > no-eol.txt
    printf 'ab\fcd\vef\n' > formfeed.txt
    printf 'Latin-1: \351\350\340\n' > latin1.txt
    printf '\357\273\277UTF-8 with BOM\n' > bom.txt
    printf 'tab\there\tand\there\n    spaces\n' > tabs.txt
    printf 'ab\177cd \302\205 C1\n' > del-c1.txt
    printf '漢字のある行が長く続くと折り返しの位置が問題になる。漢字のある行が長く続くと折り返しの位置が問題になる。\n' > cjk.txt
    printf 'echo \033[31mred\033[0m and \033]0;TITLE\007 title\n' > escapes.txt
    head -c 65536 /dev/urandom > random.bin
    dd if=/dev/zero of=sparse.img bs=1 count=0 seek=2G 2>/dev/null
    printf 'fn main() {\n    println!("hi");\n}\n' > main.rs
    printf '# Title\n\n- item\n' > readme.md
    printf 'a,b,c\n1,2,3\n' > table.csv
    printf 'H\b_e\b_l\b_lo bold: B\bBo\bol\bld\bd\n' > nroff.txt
)

# --- trees for copy, move, compare, sync --------------------------------
mkdir -p trees/left/sub/deep trees/right/sub
(
    cd trees
    for i in 1 2 3 4 5; do printf 'same %s\n' "$i" > "left/same$i.txt"; cp "left/same$i.txt" right/; done
    printf 'left version\n' > left/differs.txt
    printf 'right version, longer\n' > right/differs.txt
    printf 'only left\n' > left/only-left.txt
    printf 'only right\n' > right/only-right.txt
    printf 'deep\n' > left/sub/deep/file.txt
    touch -d '2001-01-01' left/same1.txt               # same bytes, other time
    mkdir many
    i=0
    while [ $i -lt 5000 ]; do : > "many/f$i"; i=$((i + 1)); done
)

# --- archives ----------------------------------------------------------
mkdir archives
(
    cd archives
    mkdir src && printf 'inside\n' > src/a.txt && printf 'two\n' > src/b.txt
    mkdir -p src/nested/deeper && printf 'deep\n' > src/nested/deeper/c.txt
    tar cf plain.tar src
    tar czf gz.tar.gz src
    tar cJf xz.tar.xz src 2>/dev/null || true
    command -v zip >/dev/null && zip -qr archive.zip src || true
    command -v 7z >/dev/null && 7z a -bd archive.7z src >/dev/null || true
    printf 'not really a zip' > broken.zip
    rm -rf src
)

# --- a git repository ---------------------------------------------------
if command -v git >/dev/null; then
    mkdir repo
    (
        cd repo
        git init -q
        git config user.email t@example.invalid
        git config user.name tester
        printf 'committed\n' > tracked.txt
        printf 'ignored\n' > .gitignore-me
        printf '.gitignore-me\n*.log\n' > .gitignore
        git add tracked.txt .gitignore && git commit -qm init
        printf 'edited\n' >> tracked.txt
        printf 'new\n' > untracked.txt
        printf 'log\n' > noise.log
        git checkout -qb feature
    )
fi

# --- shell-integration fixtures -----------------------------------------
mkdir shell
(
    cd shell
    printf '#!/bin/sh\nfor i in 1 2 3 4 5; do echo tick $i; sleep 1; done\n' > slow.sh
    printf '#!/bin/sh\nprintf "\\033[?1049h\\033[?1000h"; sleep 2; kill -9 $$\n' > dies-in-raw.sh
    printf '#!/bin/sh\nstty raw -echo; sleep 1; kill -9 $$\n' > leaves-raw.sh
    printf '#!/bin/sh\nexit 3\n' > fails.sh
    printf '#!/bin/sh\nwhile :; do date; sleep 1; done\n' > forever.sh
    chmod 755 ./*.sh
    mkdir "$(printf 'cd-target with\nnewline')" 'cd target with spaces'
)

echo "playground ready: $(pwd)"
