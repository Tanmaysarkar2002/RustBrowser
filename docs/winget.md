# Ferro on winget

winget is the package manager built into Windows 10 and 11. Once Ferro is in
its catalogue, people install and update it with:

```
winget install Ferro
winget upgrade Ferro
```

winget downloads the installer itself, so SmartScreen's "Windows protected
your PC" warning, which an unsigned installer from a browser gets, does not
appear. (Microsoft scans every package before it accepts it.)

The package is `Tanmaysarkar2002.Ferro`. Its manifests, which describe each
version, live in Microsoft's [winget-pkgs](https://github.com/microsoft/winget-pkgs)
repository; `scripts/winget-manifests.sh` writes them, and the `winget`
workflow sends them there.

## How a release reaches winget

1. The **Release** workflow makes a draft release with the installer.
2. You publish the release (the repository must be public, so winget can
   download the installer).
3. The **winget** workflow starts by itself. It writes the manifests with the
   installer's checksum and opens a pull request on winget-pkgs from your
   account, using `wingetcreate`, Microsoft's tool for this.
4. Microsoft's checks install Ferro in a test machine and scan it; a
   moderator then merges the pull request. The first version usually takes a
   few days; later ones go faster. After the merge, `winget install Ferro`
   works within a few hours.

If a check fails, the pull request gets a comment and a label saying why.

## One-time setup: the WINGET_TOKEN secret

The pull request is opened from your GitHub account, so the workflow needs a
token for it:

1. GitHub → **Settings → Developer settings → Personal access tokens →
   Tokens (classic) → Generate new token (classic)**.
2. Name it "winget", pick an expiry, and tick only **public_repo**.
3. Copy the token. In this repository: **Settings → Secrets and variables →
   Actions → New repository secret**, name **WINGET_TOKEN**, paste it.

Without the secret the workflow still runs, saves the manifests as an
artifact called `winget-manifests`, and warns that it did not submit them.

On your first pull request to winget-pkgs, a bot asks you to accept
Microsoft's Contributor License Agreement: reply to it as the comment says.

## Trying it before Microsoft accepts it

`packaging/winget/<version>/` keeps each version's manifests. winget installs
from them directly, once local manifests are allowed (PowerShell as
administrator):

```
winget settings --enable LocalManifestFiles
winget install --manifest packaging\winget\0.1.3
```

## Submitting by hand

To submit a release that is already published (for example 0.1.0, if the
secret was added after publishing): **Actions → winget → Run workflow**, and
enter the version.
