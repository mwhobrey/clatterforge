#!/bin/sh
# Builds and packages the standalone Clatterforge CLI archive for Linux and macOS (Issue #98).
# Uses symbolic links for `clforge` and `clatter` -> `clatterforge` (argv[0] parity) and stages
# an `install-cli.sh` helper alongside legal notices.
set -eu

repo=$(cd "$(dirname "$0")/../.." && pwd -P)
target_root=${CLI_TARGET_DIR:-$repo/target/cli-release}
out_dir=''
version=''
skip_build=0

while [ $# -gt 0 ]; do
    case $1 in
        --target-root) target_root=$2; shift 2 ;;
        --out-dir) out_dir=$2; shift 2 ;;
        --version) version=$2; shift 2 ;;
        --skip-build) skip_build=1; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

if [ -z "$version" ]; then
    version=$(python3 - "$repo/Cargo.toml" <<'PY'
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
m = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
if not m:
    raise SystemExit("version not found in Cargo.toml")
print(m.group(1))
PY
)
fi
[ -n "$out_dir" ] || out_dir=$repo/dist/cli/$version

if [ $skip_build -eq 0 ]; then
    echo '== standalone CLI binaries (release)'
    CARGO_TARGET_DIR=$target_root cargo build --release --locked \
        --manifest-path "$repo/Cargo.toml" -p clatterforge -p clatterforge-edge
fi

release_dir=$target_root/release
[ -x "$release_dir/clatterforge" ] || { echo "missing binary: $release_dir/clatterforge" >&2; exit 1; }
[ -x "$release_dir/clatterforge-edge" ] || { echo "missing binary: $release_dir/clatterforge-edge" >&2; exit 1; }

triple=$(rustc -vV | sed -n 's/^host: //p')
archive_base="clatterforge-cli-${version}-${triple}"
stage_dir=$(mktemp -d)
trap 'rm -rf "$stage_dir"' EXIT
payload_dir="$stage_dir/$archive_base"
mkdir -p "$payload_dir/bin"

install -m 755 "$release_dir/clatterforge" "$release_dir/clatterforge-edge" "$payload_dir/bin/"
ln -s clatterforge "$payload_dir/bin/clforge"
ln -s clatterforge "$payload_dir/bin/clatter"

for notice in LICENSE NOTICE THIRD_PARTY_NOTICES.md; do
    [ -f "$repo/$notice" ] || { echo "Required notice file missing: $repo/$notice" >&2; exit 1; }
    cp "$repo/$notice" "$payload_dir/$notice"
done

cat > "$payload_dir/install-cli.sh" <<'EOF'
#!/bin/sh
# Installs the Clatterforge CLI and Spark into PREFIX (default ~/.local/bin).
set -eu
script_dir=$(cd "$(dirname "$0")" && pwd -P)
dest=${PREFIX:-"$HOME/.local/bin"}
mkdir -p "$dest"
install -m 755 "$script_dir/bin/clatterforge" "$script_dir/bin/clatterforge-edge" "$dest/"
ln -sf clatterforge "$dest/clforge"
ln -sf clatterforge "$dest/clatter"
echo "Installed clatterforge, clforge, clatter, and clatterforge-edge to $dest"
case ":${PATH}:" in
    *":$dest:"*) ;;
    *) echo "Add $dest to PATH: export PATH=\"$dest:\$PATH\"" ;;
esac
EOF
chmod 755 "$payload_dir/install-cli.sh"

mkdir -p "$out_dir"
tarball="$out_dir/${archive_base}.tar.gz"
tar -C "$stage_dir" -czf "$tarball" "$archive_base"

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$out_dir" && sha256sum "${archive_base}.tar.gz" > "${archive_base}.tar.gz.sha256")
else
    (cd "$out_dir" && shasum -a 256 "${archive_base}.tar.gz" > "${archive_base}.tar.gz.sha256")
fi

echo "Created $tarball"
