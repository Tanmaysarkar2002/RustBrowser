#!/usr/bin/env bash
# Write the winget manifests for one Ferro release, for a pull request to
# microsoft/winget-pkgs (the release workflow's winget job sends them with
# wingetcreate; see docs/winget.md).
#
#   scripts/winget-manifests.sh VERSION SHA256 [OUT_DIR]
#
# SHA256 is the Windows installer's, from the release's SHA256SUMS.txt.
# Writes OUT_DIR (default dist/winget) with the three manifest files.
set -euo pipefail

version=${1:?usage: winget-manifests.sh VERSION SHA256 [OUT_DIR]}
sha=${2:?usage: winget-manifests.sh VERSION SHA256 [OUT_DIR]}
out=${3:-dist/winget}

[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must look like 1.2.3" >&2; exit 1; }
[[ $sha =~ ^[0-9A-Fa-f]{64}$ ]] || { echo "SHA256 must be 64 hex digits" >&2; exit 1; }

id=Tanmaysarkar2002.Ferro
repo=https://github.com/Tanmaysarkar2002/RustBrowser
schema=1.10.0
# Inno Setup registers the uninstaller under the installer's AppId plus "_is1"
# (packaging/windows/ferro.iss); winget matches the installed app by it.
product_code='{24785994-A85F-43B4-90E3-6E47CD8D42D8}_is1'

mkdir -p "$out"
header() {
    echo "# yaml-language-server: \$schema=https://aka.ms/winget-manifest.$1.$schema.schema.json"
    echo
    echo "PackageIdentifier: $id"
    echo "PackageVersion: $version"
}

{
    header version
    echo "DefaultLocale: en-US"
    echo "ManifestType: version"
    echo "ManifestVersion: $schema"
} >"$out/$id.yaml"

{
    header installer
    cat <<EOF
InstallerType: inno
Scope: machine
ElevationRequirement: elevatesSelf
InstallModes:
- interactive
- silent
- silentWithProgress
UpgradeBehavior: install
MinimumOSVersion: 10.0.0.0
ProductCode: '$product_code'
AppsAndFeaturesEntries:
- DisplayName: Ferro
  Publisher: Ferro contributors
  DisplayVersion: $version
  ProductCode: '$product_code'
Installers:
- Architecture: x64
  InstallerUrl: $repo/releases/download/v$version/ferro-$version-windows-x64-setup.exe
  InstallerSha256: ${sha^^}
ManifestType: installer
ManifestVersion: $schema
EOF
} >"$out/$id.installer.yaml"

{
    header defaultLocale
    cat <<EOF
PackageLocale: en-US
Publisher: Ferro contributors
PublisherUrl: $repo
PublisherSupportUrl: $repo/issues
PackageName: Ferro
PackageUrl: $repo
License: MIT OR Apache-2.0
LicenseUrl: $repo#license
ShortDescription: A Chromium-based browser that puts idle tabs to sleep without losing your work.
Description: |-
  Ferro is a desktop browser written in Rust on top of Chromium. Tabs you are not using sleep to
  free memory and wake up exactly where you left them. It blocks ads and trackers, keeps history
  and bookmarks encrypted on disk, and has a vertical tab sidebar and a command bar.
Moniker: ferro
Tags:
- ad-blocker
- browser
- chromium
- privacy
- rust
- web-browser
ReleaseNotesUrl: $repo/releases/tag/v$version
ManifestType: defaultLocale
ManifestVersion: $schema
EOF
} >"$out/$id.locale.en-US.yaml"

echo "winget manifests for $id $version in $out"
