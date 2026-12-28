#!/usr/bin/env bash
# What Linux can tell about the Windows run, for a CI without a Windows machine.
#   windows.sh paths   no source names a unix path or program that is not in unix-paths.allowed
#   windows.sh build   the code and tests that Windows compiles also type-check for Windows
#   windows.sh test    every test passes with a temp folder named like the one on Windows
# It does not replace a Windows run: see "Not seen here" at the end of this file.
set -euo pipefail
cd "$(dirname "$0")/../.."
scratch=
trap 'rm -rf "$scratch"' EXIT

# unix-paths.pl reads the strings of every Rust file, whatever the root of the path is called.
paths() {
  local allowed=tools/ci/unix-paths.allowed found
  found="$(git ls-files -z --cached --others --exclude-standard -- '*.rs' |
    xargs -0 perl tools/ci/unix-paths.pl)"
  if ! diff <(grep -vE '^(#|$)' "$allowed" | LC_ALL=C sort -u) \
    <(sed -E 's/\t(.*):[0-9]+$/ \1/' <<<"$found" | LC_ALL=C sort -u); then
    echo "A unix path or program changed in the sources (> new, < gone)." >&2
    echo "Use std::env::temp_dir() instead. Add it to $allowed only when Windows never opens" >&2
    echo "the path or starts the program, as in code behind #[cfg(unix)]. New places:" >&2
    sort -t $'\t' -k2,2V <<<"$found" | grep -vFf <(grep -vE '^(#|$)' "$allowed" | sed -E 's/ (crates[^ ]*)$/\t\1:/') >&2 || true
    return 1
  fi
}

# `cargo check` only type-checks, so the C parts of the dependencies need no real Windows
# compiler: a stand-in that writes empty objects lets their build scripts finish.
build() {
  local target=x86_64-pc-windows-msvc bin
  scratch="$(mktemp -d)"
  bin="$scratch"
  cat > "$bin/stub" <<'STUB'
#!/usr/bin/env bash
for arg in "$@"; do
  case "$arg" in
    -Fo*|/Fo*|-out:*|/out:*|-OUT:*|/OUT:*) out="${arg#?[FfOo][oUu]}"; out="${out#[tT]:}"; : > "$out" ;;
  esac
  if [ "${previous:-}" = "-o" ]; then : > "$arg"; fi
  previous="$arg"
done
STUB
  chmod +x "$bin/stub"
  CC_x86_64_pc_windows_msvc="$bin/stub" CXX_x86_64_pc_windows_msvc="$bin/stub" \
  AR_x86_64_pc_windows_msvc="$bin/stub" AWS_LC_SYS_PREBUILT_NASM=1 \
    cargo check --locked --workspace --all-features --all-targets --target "$target"
}

# The temp folder's name carries a drive, backslashes and a short name, as on GitHub's Windows
# machine. A test that writes such a path into a double-quoted YAML or JSON text fails here too.
run_tests() {
  local temp
  cargo test --locked --workspace --all-features --no-run
  scratch="$(mktemp -d)"
  temp="$scratch/C:\\Users\\RUNNER~1\\AppData\\Local\\Temp"
  mkdir "$temp"
  # Windows reads "/" and "\" as the same separator, so both spellings lead to this folder.
  mkdir -p "$scratch/C:/Users/RUNNER~1/AppData/Local"
  ln -s "$temp" "$scratch/C:/Users/RUNNER~1/AppData/Local/Temp"
  touch -d '1 hour ago' "$temp"
  touch -d '1 minute ago' "$scratch/before"
  # The folder is set for the test programs only, by cargo's runner, so nothing between this
  # script and them can replace it. The skipped test is ignored on Windows as well: its
  # reference texts carry unix paths.
  cargo test --locked --workspace --all-features --no-fail-fast \
    --config "target.'cfg(all())'.runner = ['env', 'TMPDIR=$temp']" \
    -- --test-threads=4 --skip the_run_matches_the_reference_on_every_scenario
  if [ ! "$temp" -nt "$scratch/before" ]; then
    echo "No test used the Windows-like temp folder: this check checked nothing." >&2
    return 1
  fi
}

case "${1:-}" in
  paths) paths ;;
  build) build ;;
  test) run_tests ;;
  *) echo "usage: windows.sh paths|build|test" >&2; exit 2 ;;
esac

# Not seen here, only on a real Windows machine: code behind cfg(windows) is type-checked but
# never run; "/" still separates folders; files that are open can be deleted and renamed;
# names differ by upper and lower case; line endings stay "\n"; cmd.exe, exit codes, file
# rights, the clock, the network layer and linking behave as on Linux.
#
# Not seen by "paths", which reads the string literals of the Rust files:
#   a path put together from parts, such as "/" and "data" joined, a byte array, or a variable;
#   a path glued to a word before it, such as "-I/data", or whose first name starts with one of
#   the characters * = ? ! # ( [ and a bare "/" outside Path::new and PathBuf::from;
#   a second use of a listed path in the same file, and whether code runs on Windows at all;
#   a text that is sent as a web address and also opened: the address argument of a request
#   call and what follows "GET " and the like in a text are taken for addresses;
#   text in ordinary comments, in other files that the sources include, and a program name
#   that is not written directly in Command::new.
