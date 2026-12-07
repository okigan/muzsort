# muzsort

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.png">
  <img alt="muzsort: videos in, tagged MP3s out" src="docs/screenshot-light.png" width="100%">
</picture>

## ⬇️ Download

| Platform | Download |
|---|---|
| **Windows** 10/11 (x64) | [**muzsort-windows-setup.exe**](https://github.com/okigan/muzsort/releases/latest/download/muzsort-windows-setup.exe) · [MSI](https://github.com/okigan/muzsort/releases/latest/download/muzsort-windows.msi) |
| **macOS** (Apple Silicon) | [**muzsort-macos-apple-silicon.dmg**](https://github.com/okigan/muzsort/releases/latest/download/muzsort-macos-apple-silicon.dmg) |

All versions: [Releases](https://github.com/okigan/muzsort/releases) · Latest CI builds: [Actions → build](https://github.com/okigan/muzsort/actions/workflows/build.yml) (under *Artifacts*)

> Not code-signed yet: on Windows click *More info → Run anyway*; on macOS right-click the app → *Open* the first time.

Desktop app (Windows + macOS) that pulls the audio out of video files, recognises the song
by its sound, and saves neatly named, fully tagged MP3s.

- **MP3 output** (320k default, CBR or VBR). If a video already has an MP3 track it is copied, not re-encoded.
  *Original (M4A)* mode copies AAC audio losslessly instead.
- **Names → tags**: artist/title parsed from file names with editable patterns (`{artist} - {title}` …).
- **Song recognition** ("Shazam-like"), tried in order, free first:
  | Service | What it does | Cost | Key |
  |---|---|---|---|
  | AcoustID + Chromaprint | fingerprints the whole track → MusicBrainz | free (non-commercial) | [application key](https://acoustid.org/new-application); user key (from 2027) via **Link account…** |
  | AudD | recognises a 12 s snippet, tolerant of talking/noise | 300 free, then $5/mo | [token](https://dashboard.audd.io/) |
  | ACRCloud | commercial recognition engine | 14-day trial | [console](https://console.acrcloud.com/) host + key + secret |
  | MusicBrainz search | by artist/title from the name | free | – |

  Shazam itself has no API that works on Windows (ShazamKit is Apple-only).
- Tags written: artist, title, album, album artist, track, year, genre (ID3v2.3 for MP3 so Windows Explorer shows them).

## Develop

```bash
npm install
npm run dev          # uses ffmpeg/fpcalc from PATH (brew install ffmpeg chromaprint / winget install ffmpeg)
cd src-tauri && cargo test   # includes an end-to-end test on data/1789.mp4
```

## Build installers

```bash
npm run build        # downloads ffmpeg + fpcalc for this platform, bundles them, builds .app/.dmg or .msi/.exe
```

To ship an AcoustID **application key** inside the app (so users only add their personal user key):

```bash
MUZSORT_ACOUSTID_APP_KEY=yourAppKey npm run build
```

`scripts/fetch-deps.mjs` places the helpers in `src-tauri/binaries/` (sha256-verified for BtbN builds).
Windows installers are built on Windows, or by the GitHub Actions workflow in `.github/workflows/build.yml`
(run it manually or push a `v*` tag).

### Bundled third-party binaries
- ffmpeg — Windows/Linux: BtbN LGPL builds; macOS: martin-riedl.de static build (GPL). Distributing the
  app means complying with those licences (include notices, offer source).
- fpcalc — Chromaprint 1.6.2 (MIT, links FFmpeg → LGPL-2.1).
