# Rill media helpers for Windows x64

Rill runs four unmodified command-line programs. FFmpeg and ffprobe share
seven DLLs. [SHA256SUMS.txt](SHA256SUMS.txt) lists the SHA-256 hashes of
all eleven files. Keep these notices with the helpers.

| Program | Version | Terms for this build | Release and published SHA-256 |
| --- | --- | --- | --- |
| yt-dlp.exe | 2026.12.12 with EJS 0.9.0 | GPL-3.0-or-later | [Release](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12) · [SHA2-256SUMS](https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/SHA2-256SUMS) |
| deno.exe | 2.9.10 | MIT, with third-party components | [Release](https://github.com/denoland/deno/releases/tag/v2.9.10) · [ZIP checksum](https://github.com/denoland/deno/releases/download/v2.9.10/deno-x86_64-pc-windows-msvc.zip.sha256sum) |
| ffmpeg.exe, ffprobe.exe and seven DLLs | n9.1-7-gb19b76de55-20261130 | LGPL-3.0-or-later, shared | [FFmpeg-Builds release](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-11-30-12-45) · [checksums.sha256](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/checksums.sha256) |

## Before redistributing binaries

Preserve copyright notices, license texts and recipients' rights to modify
and redistribute the covered software. For a download distribution, make
the complete corresponding source available at no extra charge and give
clear directions beside the binary download. Keep that access available for
the required period, including when relying on another host. Include the
relevant dependency sources, patches and build scripts. Keep the FFmpeg
DLLs replaceable with compatible modified versions. Review the third-party
dependencies' own terms, including those linked into the DLLs.

This directory supplies notices and source references. It does not contain
a complete corresponding-source or relinking package. See
[GPL v3 §6](GPL-3.0.txt), [LGPL v3 §4](ffmpeg-LGPL-3.0.txt) and
[FFmpeg's guidance](https://ffmpeg.org/legal.html).

## yt-dlp

The [upstream licensing statement](https://github.com/yt-dlp/yt-dlp/blob/2026.12.12/README.md#license)
applies GPL v3 or later to the combined PyInstaller executable. The core
and EJS have their own Unlicense texts in [yt-dlp-LICENSE.txt](yt-dlp-LICENSE.txt)
and [yt-dlp-ejs-LICENSE.txt](yt-dlp-ejs-LICENSE.txt). The matching
[third-party notices](yt-dlp-THIRD_PARTY_LICENSES.txt) include the component
licenses, project URLs and upstream source contact.

- [Release source tarball](https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.tar.gz),
  [source tree](https://github.com/yt-dlp/yt-dlp/tree/2026.12.12),
  [build workflow](https://github.com/yt-dlp/yt-dlp/blob/2026.12.12/.github/workflows/build.yml)
  and [dependency lockfile](https://github.com/yt-dlp/yt-dlp/blob/2026.12.12/uv.lock).
- [EJS source](https://github.com/yt-dlp/ejs/tree/0.9.0) and
  [published package](https://pypi.org/project/yt-dlp-ejs/0.9.0/).
  The two embedded solver files match the 0.9.0 wheel byte for byte.
  No separate EJS download is needed.

## Deno

Copyright 2018–2026 the Deno authors. Retain the [MIT license](deno-LICENSE.txt).
See the [Deno source](https://github.com/denoland/deno/tree/v2.9.10) and
[dependency lockfile](https://github.com/denoland/deno/blob/v2.9.10/Cargo.lock).
The other `deno-*` files preserve upstream notices for the following components.

- [V8 15.8.62.23-rusty](https://github.com/denoland/v8/tree/297f7771e10071f09a77a53b3d1955957e4ceca5),
  [rusty_v8 158.0.0](https://github.com/denoland/rusty_v8/tree/v158.0.0)
  and [ICU](https://chromium.googlesource.com/chromium/deps/icu/+/2a51536dfb3b448bdf3dae70c782ea2879c90904/LICENSE).
- [TypeScript 6.0.3](https://github.com/microsoft/TypeScript/tree/v6.0.3)
  and [Node and Undici type definitions](https://github.com/denoland/deno/tree/v2.9.10/cli/tsc/dts/node).

## FFmpeg and ffprobe

Copyright 2000–2026 and 2007–2026 respectively, the FFmpeg developers.
This software is based in part on the work of the Independent JPEG Group.
Rill makes no changes to the upstream executables or DLLs.

The [build configuration](ffmpeg-build.txt) uses `--enable-version3`,
`--enable-shared` and `--disable-static`. It omits `--enable-gpl` and
`--enable-nonfree`. This build has no
libx264 or libx265 encoders. The [LGPL text](ffmpeg-LGPL-3.0.txt) is
identical to the archive's LICENSE.txt. The [source licensing notes](ffmpeg-licensing.md)
explain how build options affect the applicable license. The
[build scripts' MIT license](ffmpeg-builds-LICENSE.txt) covers the build
scripts themselves.

- [Exact FFmpeg source](https://github.com/FFmpeg/FFmpeg/tree/b19b76de5528db185d0887a931957afbb16d3194)
  and [source archive](https://github.com/FFmpeg/FFmpeg/archive/b19b76de5528db185d0887a931957afbb16d3194.tar.gz).
- [FFmpeg-Builds scripts](https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/c749f2e6531ef8ff4b83c5babe7af739d5243aa6),
  [win64 shared LGPL variant](https://github.com/FFmpeg-Builds/FFmpeg-Builds/blob/c749f2e6531ef8ff4b83c5babe7af739d5243aa6/variants/win64-lgpl-shared.sh),
  [9.1 branch selection](https://github.com/FFmpeg-Builds/FFmpeg-Builds/blob/c749f2e6531ef8ff4b83c5babe7af739d5243aa6/addins/9.1.sh)
  and [dependency recipes](https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/c749f2e6531ef8ff4b83c5babe7af739d5243aa6/scripts.d).
  Some recipes use moving references. Preserve the exact source revisions
  used by the binary provider when preparing a release.

## Reproducing the helper directory

From the Rill source root, use Python 3.9 or newer. The fetcher checks the
published SHA-256 values pinned in the script before extraction and checks
each executable and DLL separately. It never launches a helper.

```powershell
python scripts/fetch_media.py
python scripts/fetch_media.py --verify
```

The first command populates `.tools/media/` and reuses matching files.
The second verifies the installed files offline. For a portable package,
copy the files listed in [SHA256SUMS.txt](SHA256SUMS.txt) from `.tools/media/`
into `media/` next to Rill. Keep all seven DLLs in the same directory as
`ffmpeg.exe` and `ffprobe.exe`. Include this notices directory alongside
`media/`. The upstream ZIP also contains ffplay and development files
that Rill does not use.

The [build provider's retention policy](https://github.com/FFmpeg-Builds/FFmpeg-Builds#release-retention-policy)
keeps month-end builds for two years. To restore from privately retained
release assets, use `python scripts/fetch_media.py --from-dir PATH` with
these original filenames in PATH.

```text
4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6  yt-dlp.exe
a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d  deno-x86_64-pc-windows-msvc.zip
6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7  ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip
```
