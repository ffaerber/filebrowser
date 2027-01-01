# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- `--share-page` sends "Share" on a file to another page that makes the link,
  such as a gateway's, with the file's path filled in.

## [0.3.0] - 2026-12-18

### Added
- Sign-in by a trusted header for running behind a sign-in gateway:
  `--auth-header` and `--auth-header-perms`. Only allowed on a loopback
  address ([#1](https://github.com/ffaerber/filebrowser/issues/1)).
- `--shares false` turns public share links off, including links made before
  ([#1](https://github.com/ffaerber/filebrowser/issues/1)).
- Statically linked Linux binaries (`x86_64-unknown-linux-musl`,
  `aarch64-unknown-linux-musl`) on the releases page.
- MIT license.

### Fixed
- `--address localhost` is accepted (it was refused as an invalid address).

## [0.1.0] - 2026-12-18

The first release: a self-hosted web file browser written in Rust, as a
replacement for the deprecated filebrowser/filebrowser.

### Files
- Browse, sort and search folders; upload files and whole folders with
  progress, streamed to disk; create, rename, move, copy and delete.
- Download files, folders or a selection as a streamed zip.
- Public share links for files and folders, with optional expiry.

### Viewing and editing
- Video and audio player: playlists from the folder, subtitles (`.srt`,
  `.vtt`), album covers and tags (MP3, FLAC, Ogg, Opus), resume where you
  stopped, picture-in-picture, fullscreen, keyboard shortcuts and system
  media keys.
- Markdown rendered safely, with an editor and a live side-by-side preview.
- Rich text documents (`.rtf`) viewed and edited; Apple `.rtfd` bundles
  viewed with their pictures.
- Code and text viewer and editor with line numbers; images and PDFs.

### Users and sign-in
- Local users with Argon2id passwords, managed in the web UI or with
  `filebrowser users`.
- Single sign-on with Keycloak or another OpenID Connect provider, with
  roles for permissions and a personal folder per user. A docker-compose
  setup with Keycloak is included.

### Security
- Hardened against the kinds of problems reported for the original File
  Browser: symlink escapes, zip-slip, stale or retargeted share links,
  sessions surviving sign-out, shared home folders, and login abuse. See
  `tests/security.rs`.

### Running it
- A single binary with the web UI built in, for Linux (x86_64, ARM64) and
  macOS (Apple Silicon).
- Docker image `ghcr.io/ffaerber/filebrowser`, running as a non-root user
  with a health check.

[Unreleased]: https://github.com/ffaerber/filebrowser/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/ffaerber/filebrowser/compare/v0.1.0...v0.3.0
[0.1.0]: https://github.com/ffaerber/filebrowser/releases/tag/v0.1.0
