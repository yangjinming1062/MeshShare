#!/bin/bash
# Package the Linux amd64 binary and check its glibc 2.35 compatibility.
set -euo pipefail
if [[ $# != 3 || ! $1 =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
    echo "usage: build-deb.sh MAJOR.MINOR.PATCH LINUX_AMD64_BINARY OUTPUT_DIRECTORY" >&2
    exit 2
fi
version=$1
binary=$2
cli=$(dirname "$binary")/meshshare-cli
output=$3
here=$(cd "$(dirname "$0")" && pwd)
web=$here/../../../frontend/dist
test -s "$web/index.html"
if [[ $("$binary" --version) != "meshshare-headless $version" ]]; then
    echo "MESHSHARE_VERSION must match the Debian package version" >&2
    exit 1
fi
if [[ $("$cli" --version) != "meshshare-cli $version" ]]; then
    echo "Build meshshare-cli alongside the headless node with the same MESHSHARE_VERSION" >&2
    exit 1
fi
export LC_ALL=C
required=
for executable in "$binary" "$cli"; do
    readelf -h "$executable" | grep -E 'Machine:.*X86-64' >/dev/null
    candidate=$(readelf --version-info "$executable" | sed -nE 's/.*Name: GLIBC_([0-9.]+).*/\1/p' | sort -Vu | tail -n 1)
    if [[ -z $candidate ]] || ! dpkg --compare-versions "$candidate" le 2.35; then
        echo "Expected $executable to require at most GLIBC_2.35; found $candidate" >&2
        exit 1
    fi
    if [[ -z $required ]] || dpkg --compare-versions "$candidate" gt "$required"; then
        required=$candidate
    fi
    if readelf --dynamic "$executable" | grep -Ei 'NEEDED.*(webkit|gtk|gdk|ayatana|wayland|libX11|libxcb)' >/dev/null; then
        echo "Unexpected desktop runtime dependency in $executable" >&2
        exit 1
    fi
done

root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
mkdir -p "$root"/{DEBIAN,etc/profile.d,usr/bin,usr/lib/meshshare-headless/agent-skills/meshshare,lib/systemd/system,usr/share/meshshare-headless/web,usr/share/doc/meshshare-headless} "$output"
install -m 0755 "$binary" "$root/usr/bin/meshshare-headless"
install -m 0755 "$cli" "$root/usr/lib/meshshare-headless/meshshare-cli"
ln -s ../lib/meshshare-headless/meshshare-cli "$root/usr/bin/meshshare-headless-cli"
install -m 0644 "$here/../../../.agents/skills/meshshare/SKILL.md" "$root/usr/lib/meshshare-headless/agent-skills/meshshare/SKILL.md"
install -m 0644 "$here/../agent-skill-login.sh" "$root/etc/profile.d/meshshare-headless-agent.sh"
install -m 0644 "$here"/*.service "$here"/*.socket "$root/lib/systemd/system/"
install -m 0644 "$here/../../../LICENSE" "$root/usr/share/doc/meshshare-headless/copyright"
cp -R "$web/." "$root/usr/share/meshshare-headless/web/"
find "$root/usr/share" -type d -exec chmod 0755 {} +
find "$root/usr/share" -type f -exec chmod 0644 {} +
install -m 0755 "$here"/{postinst,prerm,postrm} "$root/DEBIAN/"
cat >"$root/DEBIAN/control" <<CONTROL
Package: meshshare-headless
Version: $version
Architecture: amd64
Maintainer: MeshShare <maintainers@users.noreply.github.com>
Section: net
Priority: optional
Depends: libc6 (>= $required), libgcc-s1, systemd (>= 249), init-system-helpers, adduser, ca-certificates
Description: MeshShare headless LAN clipboard and file sharing node
 Runs the MeshShare node and temporary mobile web page as a system service.
CONTROL
chmod 0755 "$root"
package=meshshare-headless_${version}_amd64.deb
dpkg-deb --build --root-owner-group -Zxz -z4 "$root" "$output/$package"
(cd "$output" && sha256sum "$package" > "$package.sha256")
