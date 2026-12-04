# The Joyshop private build

This tree is PdfCraft built as **Joyshop V1.1**, a private desktop build for our own use. It is not
a release of the upstream project, it is not published anywhere, and nobody else is expected to run
it. That changes two things people can see: it never asks for a newer version, and the version it
shows is ours rather than a release number.

## No updater, at all

Upstream PdfCraft checks GitHub Releases at start (Preferences permitting), offers the release page
from Help ▸ Check for updates, and can install the update and restart itself. A private build must
never do that: the first launch after an upstream release would replace it with the official build.

So the update client is not "switched off", it is not compiled in:

- `crates/ui-egui/Cargo.toml` builds the `craft` facade without its `update` feature, so
  `craft::update` (craft-update) is not in the dependency graph; `craft-update` is no longer a
  workspace dependency either.
- The updater, the check at start, Help ▸ Check for updates and the command behind it, the
  Preferences row and its `update_check_at_start` settings field, the pending update started on
  exit, and the Windows `--finish-update` helper (`apps/pdfcraft/src/main.rs`) are all gone, with
  their integration test `crates/ui-egui/tests/it/updates.rs`.
- `AppServices::new` no longer takes an update source, so a test cannot stand one in.
- `parity/acrobat-features.toml` records the Acrobat feature as `na`, with the reason.

There is nothing left to contact a release server: the binary carries no `api.github.com`, no
`/releases`, no "Check for updates" string. `rg 'craft::update|updater|check_for_updates'` finds no
caller.

## The version

The package version is **1.1.0** in `[workspace.package] version` (root `Cargo.toml`) and in the
per-crate `version` pins. It has to stay semver: Cargo needs one, the Windows VERSIONINFO resource
takes it, and the MSI's `ProductVersion` is numeric, so 1.1.0 is also what makes the installer a
major upgrade over an installed 0.22.0 and replaces it.

People see **`Joyshop V1.1`** instead: `crates/engine/src/build_info.rs` keeps `VERSION` (the
package version) and adds `EDITION = "Joyshop V1.1"`, which `build_info::version()` returns. About,
`pdfcraft --version`, `pdfcraft-cli --version` and the start-up log line all go through it, and
`PDFCRAFT_BUILD_LABEL` still appends a label (`Joyshop V1.1 (titlebar)`).

## Building it on Windows

```powershell
cd pdfcraft
. ..\work\env-build.ps1                      # MSVC, Windows Kits, msys64 git, LIB, font paths
cargo build --release --offline -p pdfcraft -p pdfcraft-cli --target x86_64-pc-windows-msvc
$env:PATH = "C:\Users\<you>\.dotnet\tools;$env:PATH"
pwsh -NoProfile -File packaging\windows\package.ps1 -Arch x64 -SkipBuild
```

The release build takes about 40 minutes; packaging takes about 5 and writes
`dist\release\pdfcraft-1.1.0-windows-x64.msi` and `…-portable.zip`. `package.ps1` reads the version
from `[workspace.package] version`, so a new version needs that one edit (plus the per-crate pins)
and nothing else.

The MSI is unsigned — no certificate secrets are set on this machine — so Windows shows SmartScreen
on first install. Installing per machine needs the UAC prompt; the portable zip needs neither.

## What this tree is based on

The working tree is the upstream snapshot `d492d88` (0.22.0) plus the work listed in
`docs/roadmap.md` from 2026-11 onwards: the CJK font pipeline (TTC/OTC collections, Type3 glyph
outlines with ToUnicode, the installed-face cache), per-run formatting inside a text box, the
outline-level faux italic and the run fix when a text box is left. Upstream `main` has moved far
past that snapshot (0.23.x); moving this build onto it is a separate job, not a routine merge.

## What is still upstream's

Product name, window title, About name, file names and ids stay `PdfCraft` / `pdfcraft`; the
upstream links in Help and in `--version`'s footer are left as they are. Only the version string and
the missing updater tell this build apart, which is all we need — it is not a fork meant for
distribution.