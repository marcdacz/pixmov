# Pixmov

Import photos and videos from your camera card into folders by capture date. Pixmov skips duplicates, picks the best shot from each burst and keeps your originals intact by default.

![Pixmov terminal dashboard showing import progress, statistics, throughput and live activity (sample dashboard)](docs/assets/pixmov-dashboard.png)

## Quick start

```sh
brew tap marcdacz/tap
brew trust marcdacz/tap   # Homebrew 7+ only, once per machine
brew install pixmov
```

Pass the **source** first, then the **destination**. Replace both example paths with your own.

```sh
pixmov "/Volumes/CAMERA/DCIM" "$HOME/Pictures/Events" --best-shot smart
```

Pixmov reads photos and videos from `/Volumes/CAMERA/DCIM` and copies them into `Pictures/Events` in your home folder. Smart mode picks the best shot from each burst. Smart selection is optional; omit `--best-shot smart` to use the default basic selection.

Add `--dry-run` to preview the import first.

## Documentation

- [Burst detection](docs/burst-detection.md) — Group similar frames or keep every shot.
- [Best-shot selection](docs/best-shot.md) — Choose how Pixmov ranks photos in a burst.
- [Duplicate detection, collisions and the SQLite cache](docs/duplicate-detection.md) — How content matching, filename suffixes and the index work.
- [Cleaning duplicate source files](docs/clean-source-duplicates.md) — Safely remove verified duplicate sources when you opt in.
- [Live dashboard](docs/output-modes.md#interactive-tui) — Track progress and filter activity.
- [Commands and options](docs/usage.md) — See examples and available flags.
- [Configuration](docs/configuration.md) — Save your import defaults.
- [Troubleshooting](docs/troubleshooting.md) — Resolve import errors.
- [All documentation](docs/README.md) — Browse the full topic index.

## License

Pixmov is [MIT licensed](LICENSE). Bundled third-party components and sample
images are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
